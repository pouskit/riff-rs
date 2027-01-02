//! UI drive bench: plays scenarios on the real `App` UI and writes one PNG per step plus a text log.
//!
//! No window, no audio, no network, no user file. The view is drawn off-screen by a headless wgpu renderer
//! (the same one as `iced_test::Simulator`, see `support/drive.rs`), the messages the widgets publish are given to
//! `App::update`, and the effects it returns are logged but never executed (except focus moves, which act on the
//! widget tree). Replies the real effects would produce are injected by hand with `Driver::send`.
//!
//! Single command, from the repository root:
//!
//! ```text
//! cargo test -p riff-app --features ui-ids --test ui_drive --locked -- --ignored --nocapture
//! ```
//!
//! Output: `target/ui-drive/<scenario>/<NN>-<step>.png` (960x540, or 1920x1080 with
//! `RIFF_DRIVE_FULL=1`; `Driver::snap_crop` writes a full-resolution area) and `target/ui-drive/<scenario>/steps.txt`
//! (actions, messages, effects, the visible texts and the named widgets with their bounds after each snapshot).
//! Icon buttons and pick lists are selected by name: the test only builds with the `ui-ids` feature.
//! `RIFF_DRIVE_DIR=<dir>` replaces `target/ui-drive`. `ICED_TEST_BACKEND=<name>` picks the renderer.
//! One scenario only: add its name, e.g. `-- --ignored --nocapture settings_pages`.

use iced::keyboard::{self, key};
use iced::{Point, Rectangle, Size};
#[cfg(windows)]
use riff_app::account_worker::{AccountLikes, PageError, Verb, Visit};
use riff_app::app::{Effect, Message};
use riff_app::audio_prefs::{AudioMessage, AudioTab, EqCurve, SoundField};
use riff_app::blind_test::BlindMessage;
use riff_app::explore::ExploreMessage;
use riff_app::folders::FolderMessage;
use riff_app::i18n::{I18n, UI_KEYS};
use riff_app::images::{ImageKey, SIZE_CARD, SIZE_HERO, SIZE_ROW};
use riff_app::jam::code::JamCode;
use riff_app::jam::protocol::Participant;
use riff_app::jam::state::{EntryMeta, JamState};
use riff_app::jam::{JamEvent, JamMessage, JamOut, Role};
use riff_app::listen_log::{ImportFrom, ListenLog, Read, SongInfo};
use riff_app::listen_months::{MonthKey, Period};
use riff_app::listen_stats::Stat;
use riff_app::lyrics::tvk::TvkMessage;
use riff_app::lyrics::update::LyricsMessage;
use riff_app::manage::{FolderKind, ImportKind, ImportMode, ManageMessage, ManageReply};
use riff_app::neighbours::{Reply, Reserve};
use riff_app::now_row::{NowColumn, Reason as Said};
use riff_app::offline::{Done, Missed, OfflineMessage, Reason, SaveError, SaveJob, Saved};
use riff_app::prefs::{Category, Panel, SettingsMessage};
use riff_app::rule_lists::RulesMessage;
use riff_app::rules::{Condition, Kind, RuleSort, Rules};
use riff_app::screens::Screen;
use riff_app::settings::{DiscordStatus, ThemeMode};
use riff_app::song_mixes::FROM_LIBRARY;
use riff_app::system::update_install::{self, InstallError, InstallEvent};
use riff_app::system::updates::{Outcome, Release};
use riff_app::taste::Order;
use riff_app::theme::cover::source_from_image;
use riff_app::theme::fonts::UiFont;
use riff_app::theme::tokens::playbar;
use riff_app::ui::{
  HomeRow, ListId, Modal, PlayerMessage, ReplyTag, SearchFilter, SidePanel, TrackCommand, UiMessage,
};
use riff_app::user_data::{
  DailyMix, DailyMixes, Playlist, SOURCE_TASTE, SavedAlbum, SongMixes, SortMode, Track, UserData,
};
use riff_app::visuals::blur;
use riff_app::visuals::viz::FREQ_BINS;
use riff_audio::Event as AudioEvent;
use riff_core::net::system_proxy::Notice;
use riff_taste::{Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, SongId, Source};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[path = "support/drive.rs"]
mod drive;

use drive::{Driver, SIZE, drive_app};

#[path = "support/whole.rs"]
mod whole;

/// Settle time of the slide of the playback panel and of a hover fade.
const SETTLE: Duration = Duration::from_millis(1000);

// Icon buttons are SVG, which `iced_selector` cannot match by text: the driver finds them by the `widget::Id`
// that the `ui-ids` feature gives them (`riff_app::ui_ids` lists the names).
/// Half sides of a button and of the ring around it where its tooltip is drawn, in logical pixels, and the least
/// number of logical pixels a tooltip changes there.
const BUTTON_HALF: f32 = 24.0;
const RING_HALF: f32 = 90.0;
const TOOLTIP_PIXELS: f32 = 400.0;
/// Out of every button and of the panels (a point, not a widget).
const NEUTRAL: Point = Point::new(960.0, 540.0);

fn open_settings(d: &mut Driver) {
  d.click_id("sidebar-settings");
  assert_eq!(d.app.screen, riff_app::screens::Screen::Settings);
}

#[test]
#[ignore]
fn playback_panel() {
  let mut d = Driver::new("playback_panel", drive_app());
  assert!(!d.app.ui.expanded.open);
  // The bar background, cover and title expand the panel.
  d.click_text("Midnight City 1");
  assert!(
    d.app.ui.expanded.open,
    "a press on the bar title opens the panel"
  );
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  d.snap("panel-open");

  d.escape();
  assert!(!d.app.ui.expanded.open, "Escape closes the panel");
  d.advance(SETTLE);
  d.snap("panel-closed-by-escape");

  d.click_text("Midnight City 1");
  assert!(d.app.ui.expanded.open);
  d.advance(SETTLE);
  let queued = d.app.player.queue.len();
  assert!(queued > 1, "the fixture queue has several tracks");
  let upcoming: Vec<usize> = (1..queued).collect();
  d.app.player.remove_from_queue(&upcoming);
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  d.snap("panel-after-the-last-title");
  assert!(
    d.app.ui.expanded.open,
    "the panel stays open while a track is playing"
  );
}

#[test]
#[ignore]
fn settings_pages() {
  let mut d = Driver::new("settings_pages", drive_app());
  open_settings(&mut d);
  d.leave();
  d.snap("settings-opened");
  for page in ["Integrations", "Playback", "Lyrics"] {
    d.click_text(page);
    d.leave();
    d.snap(&format!("settings-{}", page.to_lowercase()));
  }
  let category = format!("{:?}", d.app.settings.settings_cat);
  assert!(
    category.to_lowercase().contains("lyrics"),
    "last page opened: {category}"
  );
}

/// Settings, Advanced: an address added and switched on waits for a restart; then, as after that restart, the lines
/// of a proxy in use, silent and unreadable.
#[test]
#[ignore]
fn settings_proxy() {
  for (size, height) in [(SIZE, "1080"), (Size::new(1280.0, 720.0), "720")] {
    let mut app = drive_app();
    app.settings.adv_open = true;
    let mut d = Driver::new(&format!("settings_proxy_{height}"), app);
    d.resize(size);
    let window = Rectangle::new(Point::ORIGIN, size);
    let shows = |d: &mut Driver, wanted: &str| d.visible_texts().iter().any(|(t, _)| t == wanted);
    open_settings(&mut d);
    d.send(Message::Settings(SettingsMessage::OpenCategory(
      Category::Advanced,
    )));
    d.advance(SETTLE);

    let address = "http://127.0.0.1:10808";
    d.send(Message::Manage(ManageMessage::ProxyInput(
      address.to_string(),
    )));
    d.click_text("+");
    assert_eq!(d.app.settings.proxy_list, [address]);
    d.take_effects();
    d.click_id("proxy-switch");
    assert!(d.app.settings.proxy_enabled);
    let effects = d.take_effects();
    assert!(
      matches!(effects.as_slice(), [Effect::SaveSettings(_)]),
      "{effects:?}"
    );
    d.leave();
    assert!(shows(&mut d, "Restart Riff to apply"));
    d.snap_crop("waits-for-a-restart", window);

    d.app.ui.manage.storage.proxy_at_launch = Some(address.to_string());
    let label = || "127.0.0.1:10808".to_string();
    for (notice, line, name) in [
      (
        Notice::InUse(label()),
        "Riff goes through 127.0.0.1:10808",
        "in-use",
      ),
      (
        Notice::Silent(label()),
        "127.0.0.1:10808 does not answer: Riff stays offline until it does",
        "silent",
      ),
      (
        Notice::Unreadable,
        "Riff cannot read this proxy address",
        "unreadable",
      ),
    ] {
      d.app.ui.manage.storage.system_proxy = Some(notice);
      assert!(shows(&mut d, line), "{line}");
      assert!(!shows(&mut d, "Restart Riff to apply"), "{line}");
      d.snap_crop(name, window);
    }

    d.send(Message::Manage(ManageMessage::ProxyInput(
      "proxy 1".to_string(),
    )));
    d.take_effects();
    d.click_text("+");
    assert_eq!(d.app.settings.proxy_list, [address]);
    assert_eq!(d.app.ui.manage.storage.proxy_input, "proxy 1");
    let effects = d.take_effects();
    assert!(
      matches!(effects.as_slice(), [Effect::Toast(..)]),
      "{effects:?}"
    );
  }
}

/// The settings merged into one row are reached by name: the home switches, `Import` and `Jam servers`.
#[test]
#[ignore]
fn settings_merged_rows() {
  let mut app = drive_app();
  app.settings.adv_open = true;
  let mut d = Driver::new("settings_merged_rows", app);
  open_settings(&mut d);

  d.send(Message::Settings(SettingsMessage::Search(
    "home".to_string(),
  )));
  d.advance(SETTLE);
  d.click_id("home-section-sp-songs-sec");
  assert!(d.app.settings.home_wave);
  assert_eq!(d.app.settings.home_hidden, ["sp-songs-sec"]);
  d.click_id("home-section-sp-quick-sec");
  assert!(!d.app.settings.home_recent && d.app.settings.home_artists);
  d.leave();
  d.snap("home-switches");

  d.send(Message::Settings(SettingsMessage::Search(
    "deezer".to_string(),
  )));
  d.click_id("settings-unfold-import");
  d.advance(SETTLE);
  d.snap("import-unfolded");
  d.click_id("import-deezer");
  assert!(matches!(
    d.app.ui.modal,
    Some(riff_app::ui::Modal::Import(ImportKind::Link))
  ));
  d.escape();

  d.send(Message::Settings(SettingsMessage::Search(
    "relay".to_string(),
  )));
  d.click_id("settings-unfold-jam-servers");
  d.advance(SETTLE);
  d.snap("jam-unfolded");
  assert!(shows(&mut d, "Jam rendezvous URL"));

  d.send(Message::Settings(SettingsMessage::Search(
    "titlebar".to_string(),
  )));
  d.advance(SETTLE);
  assert!(shows(&mut d, "No settings found."));
}

/// The Discord status "Lyrics" says what others will read, at both sizes.
#[test]
#[ignore]
fn discord_lyrics() {
  const HELP: &str = "Anyone who sees your profile can read the line being sung.";
  let mut d = Driver::new("discord_lyrics", drive_app());
  open_settings(&mut d);
  d.click_text("Integrations");
  d.advance(SETTLE);
  assert!(!shows(&mut d, HELP));
  d.click_id("settings-discord-status");
  d.pick("settings-discord-status", 4, 5);
  assert_eq!(d.app.settings.discord_status, DiscordStatus::Lyrics);
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    d.resize(size);
    d.advance(SETTLE);
    d.leave();
    assert!(shows(&mut d, HELP), "{size:?}");
    d.snap(&format!("lyrics-{}", size.height));
  }
}

/// Settings, Playback: two qualities of sound, the best by default, at 1280x720 in English and French.
#[test]
#[ignore]
fn song_quality() {
  let mut d = Driver::new("song_quality", drive_app());
  open_settings(&mut d);
  d.resize(Size::new(1280.0, 720.0));
  let mut chosen = vec![d.app.data.audio_quality.clone()];
  for (lang, option) in [("en", 1), ("fr", 0)] {
    d.app.i18n = Arc::new(I18n::load(lang, Path::new("absent")));
    d.send(Message::Settings(SettingsMessage::OpenCategory(
      Category::Playback,
    )));
    d.advance(SETTLE);
    d.click_id("settings-audio-quality");
    d.leave();
    d.snap(lang);
    d.pick("settings-audio-quality", option, 2);
    chosen.push(d.app.data.audio_quality.clone());
  }
  assert_eq!(chosen, ["high", "high", "low"]);
}

/// Snapshots of one settings page, one per screen until the pane no longer moves.
fn capture_page(d: &mut Driver, category: Category, size: Size, lang: &str) {
  d.send(Message::Settings(SettingsMessage::OpenCategory(category)));
  d.advance(SETTLE);
  // The margin under the close button: a slider under the pointer would take the wheel.
  let over = Point::new(d.bounds("settings-close").center_x(), size.height * 0.5);
  let mut previous = None;
  for part in 1..=8 {
    d.leave();
    let name = format!("{}-{lang}-{}-{part}", category.key(), size.height);
    let path = d.snap(&name);
    let shot = image::open(&path).expect("reading the PNG").into_rgba8();
    if previous.as_ref() == Some(&shot) {
      std::fs::remove_file(path).expect("removing a repeated page");
      break;
    }
    previous = Some(shot);
    d.wheel(over, -size.height / 100.0);
    d.advance(SETTLE);
  }
}

/// Every settings page at both sizes, the first one also in French. Full-size PNGs with `RIFF_DRIVE_FULL=1`.
#[test]
#[ignore]
fn settings_captures() {
  let mut app = drive_app();
  app.settings.adv_open = true;
  // A still playback bar: the end of a page is where two snapshots are the same.
  app.playback.is_playing = false;
  let mut d = Driver::new("settings_captures", app);
  open_settings(&mut d);
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    d.resize(size);
    for category in Category::ALL {
      capture_page(&mut d, category, size, "en");
    }
  }
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    d.resize(size);
    capture_page(&mut d, Category::ALL[0], size, "fr");
  }
}

/// In a low window every page of the settings is in sight in the navigation, "Account" included, and it does not scroll.
#[test]
#[ignore]
fn settings_navigation() {
  let mut d = Driver::new("settings_navigation", drive_app());
  let size = Size::new(1280.0, 720.0);
  d.resize(size);
  open_settings(&mut d);
  d.advance(SETTLE);
  for lang in ["en", "fr"] {
    d.app.i18n = Arc::new(I18n::load(lang, Path::new("absent")));
    d.advance(SETTLE);
    let places = |d: &mut Driver| -> Vec<Rectangle> {
      let texts = d.visible_texts();
      Category::ALL
        .into_iter()
        .map(|category| {
          let label = d.app.i18n.t(category.label());
          texts
            .iter()
            .filter(|(text, _)| *text == label)
            .map(|(_, bounds)| *bounds)
            .min_by(|a, b| a.x.total_cmp(&b.x))
            .unwrap_or_else(|| panic!("{label} is out of sight"))
        })
        .collect()
    };
    let before = places(&mut d);
    d.wheel(before[4].center(), -20.0);
    d.advance(SETTLE);
    assert_eq!(places(&mut d), before, "{lang}: the navigation scrolled");
    d.leave();
    for category in [
      Category::General,
      Category::Appearance,
      Category::HomeLayout,
      Category::About,
      Category::Account,
    ] {
      d.send(Message::Settings(SettingsMessage::OpenCategory(category)));
      d.advance(SETTLE);
      d.snap_crop(
        &format!("{lang}-{}", category.key()),
        Rectangle::with_size(size),
      );
    }
  }
  let account = d.app.i18n.t("Account");
  d.click_text_nth(&account, 0);
  assert_eq!(d.app.settings.settings_cat, "account");
}

/// Whether the window of the sound settings and the right column are both on screen.
fn both_shown(d: &mut Driver) -> bool {
  named_on_screen(d, "sound-window") && named_on_screen(d, "side-panel")
}

/// The buttons of the bar at the sizes of a desk screen, of a laptop and at the least one; its menu, from a right click
/// on an empty part, on the title and on a button.
#[test]
#[ignore]
fn bar_buttons() {
  let mut d = Driver::new("bar_buttons", drive_app());
  for size in [SIZE, Size::new(1280.0, 720.0), Size::new(800.0, 540.0)] {
    d.resize(size);
    d.advance(SETTLE);
    d.leave();
    let names = d.visible_names();
    let of = |id: &str| {
      let found = names.iter().find(|(name, _)| name == id);
      found
        .unwrap_or_else(|| panic!("no {id} at {}", size.width))
        .1
    };
    for id in BAR_BUTTONS {
      assert!(of(id).x + of(id).width <= size.width, "{id}");
    }
    assert!(names.iter().all(|(name, _)| name != "bar-more"));
    let (heart, dislike) = (of("bar-like"), of("bar-dislike"));
    let gap = dislike.x - heart.x - heart.width;
    assert!((0.0..16.0).contains(&gap), "side by side: {gap}");
    d.snap_crop(&format!("bar-{}", size.width), Rectangle::with_size(size));
    // Between the dislike and the shuffle button, nothing is drawn.
    let empty = Point::new(
      f32::midpoint(dislike.x + dislike.width, of("bar-shuffle").x),
      dislike.center_y(),
    );
    for (point, name) in [
      (empty, "empty"),
      (of("bar-title").center(), "title"),
      (of("bar-lyrics").center(), "button"),
    ] {
      d.right_click(point);
      d.advance(SETTLE);
      assert_eq!(menu_labels(&d)[0], "Expand player", "{name}");
      if name == "empty" {
        d.snap_crop(&format!("menu-{}", size.width), Rectangle::with_size(size));
      }
      d.escape();
      d.advance(SETTLE);
      assert!(d.app.menu.is_none() && !d.app.ui.expanded.open, "{name}");
    }
  }
  d.resize(SIZE);
  d.click_id("bar-dislike");
  let blocked = d.app.data.blocked_tracks.len();
  assert_eq!(blocked, 1, "the dislike blocks the track");
}

/// The window of the sound settings opens from the bar and closes; it takes the place of the right
/// column in one click, and gives it back.
#[test]
#[ignore]
fn sound_window() {
  let mut d = Driver::new("sound_window", drive_app());
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    let whole = Rectangle::with_size(size);
    d.resize(size);
    d.advance(SETTLE);
    d.click_id("bar-lyrics");
    d.advance(SETTLE);
    assert!(named_on_screen(&mut d, "side-panel"));
    d.click_id("bar-sound");
    d.advance(SETTLE);
    assert!(named_on_screen(&mut d, "sound-window"));
    assert!(!both_shown(&mut d), "the window closes the column");
    d.leave();
    d.snap_crop(&format!("open-{}", size.height), whole);
    d.click_id("bar-sound");
    d.advance(SETTLE);
    assert_eq!(d.app.side_shown(), SidePanel::Lyrics, "back as it was");
    assert!(!both_shown(&mut d) && named_on_screen(&mut d, "side-panel"));
    d.click_id("bar-sound");
    d.advance(SETTLE);
    // One click opens another view in its place.
    d.click_id("bar-queue");
    d.advance(SETTLE);
    assert!(named_on_screen(&mut d, "side-panel"));
    assert!(!both_shown(&mut d), "the queue closes the window");
    d.click_id("bar-queue");
    d.advance(SETTLE);
    // Its button, its cross, Escape and a click on the page close it.
    let page = Point::new(size.width / 2.0, size.height / 3.0);
    for close in ["bar-sound", "sound-close", "escape", "page"] {
      d.click_id("bar-sound");
      d.advance(SETTLE);
      assert!(d.app.sound_window_open());
      match close {
        "escape" => d.escape(),
        "page" => {
          d.hover(page);
          d.press();
          d.release();
        }
        id => d.click_id(id),
      }
      d.advance(SETTLE);
      assert!(!d.app.sound_window_open(), "{close}");
      assert!(!named_on_screen(&mut d, "sound-window"), "{close}");
      assert_eq!(d.app.side_shown(), SidePanel::Closed, "{close}");
    }
  }
}

/// Turns the pages of the row `key` with its arrow until it leaves. Returns how many clicks it took.
fn turn_to_the_end(d: &mut Driver, key: &str) -> usize {
  let (back, forward) = (format!("row-back-{key}"), format!("row-forward-{key}"));
  assert!(!named_on_screen(d, &back), "{key}: at its start");
  for turns in 1..=20 {
    d.turn_row(&forward);
    assert!(named_on_screen(d, &back), "{key}: the way back");
    if !named_on_screen(d, &forward) {
      return turns;
    }
  }
  panic!("{key} never ends");
}

/// The text is drawn whole, left of `edge`.
fn whole_before(d: &mut Driver, text: &str, edge: f32) -> bool {
  let found = d.visible_texts();
  found
    .iter()
    .any(|(shown, bounds)| shown == text && bounds.width > 20.0 && bounds.x + bounds.width <= edge)
}

/// In a small window, the arrows of the rows of cards lead to the last one and back, by the mouse and by the keyboard: on
/// the home, on Explore and in the search.
#[test]
#[ignore]
fn row_arrows() {
  let small = Size::new(1280.0, 720.0);
  let whole = Rectangle::with_size(small);
  let mut app = drive_app();
  app.data.song_mixes = Some(six_seeds());
  let mut d = Driver::new("row_arrows", app);
  d.resize(small);
  d.send(Message::Navigate(Screen::Home));
  d.advance(SETTLE);
  let songs = d
    .app
    .data
    .song_mixes
    .as_ref()
    .expect("songs")
    .tracks
    .clone();
  let last = songs.last().expect("a song").title_text().to_string();
  assert!(
    !whole_before(&mut d, &last, small.width),
    "{last} is hidden"
  );
  d.leave();
  d.snap_crop("home-start", whole);
  let turns = turn_to_the_end(&mut d, "home-songs");
  assert!(turns <= 3, "a page at a time: {turns}");
  assert!(whole_before(&mut d, &last, small.width), "{last}");
  d.leave();
  d.snap_crop("home-end", whole);
  while named_on_screen(&mut d, "row-back-home-songs") {
    d.turn_row("row-back-home-songs");
  }
  let first = songs[0].title_text().to_string();
  assert!(whole_before(&mut d, &first, small.width), "back: {first}");

  // Tab reaches the arrow, Enter turns to the end; the focus then goes to the arrow that stays.
  let arrow = d.whole_and_visible("row-forward-home-songs").0;
  let on = |focused: Option<Rectangle>, arrow: Rectangle| {
    focused.is_some_and(|focused| (focused.center_x() - arrow.center_x()).abs() < 1.0)
  };
  for _ in 0..80 {
    d.tab(false);
    let focused = d.focused_bounds();
    if on(focused, arrow) && focused.is_some_and(|at| (at.y - arrow.y).abs() < 1.0) {
      break;
    }
  }
  d.snap_crop("home-keyboard", whole);
  for _ in 0..6 {
    if !named_on_screen(&mut d, "row-forward-home-songs") {
      break;
    }
    assert!(d.key(keyboard::Key::Named(key::Named::Enter), None));
    d.rest_row();
  }
  assert!(whole_before(&mut d, &last, small.width), "keyboard: {last}");
  let back = d.whole_and_visible("row-back-home-songs").0;
  let focused = d.focused_bounds();
  assert!(on(focused, back), "{focused:?} on {back:?}");

  search_for(&mut d, "daft punk");
  let found = include_str!("../../riff-core/tests/fixtures/ytm_search_all-artist.json");
  search_reply(&mut d, SearchFilter::All, recorded(found));
  d.advance(SETTLE);
  let lists = d.app.ui.search.page().playlists.clone();
  let last = lists.last().and_then(|list| list.title.clone());
  let last = last.expect("a playlist");
  for _ in 0..30 {
    if named_on_screen(&mut d, "row-forward-playlists") {
      break;
    }
    d.wheel(Point::new(700.0, 300.0), -2.0);
    d.advance(SETTLE);
  }
  d.wheel(Point::new(700.0, 300.0), -4.0);
  d.advance(SETTLE);
  d.leave();
  d.snap_crop("search-start", whole);
  turn_to_the_end(&mut d, "playlists");
  d.leave();
  d.snap_crop("search-end", whole);
  let strip = d.app.ui.search.strips;
  assert!(strip.iter().any(|offset| *offset > 0.0), "{strip:?}");
  let texts = d.visible_texts();
  let shown = last.chars().take(8).collect::<String>();
  assert!(
    texts.iter().any(|(text, _)| text.starts_with(&shown)),
    "{last}"
  );

  // One driver at a time.
  drop(d);
  let mut d = explore_driver("row_arrows_explore");
  d.resize(small);
  d.send(explore_message(ExploreMessage::Resized {
    width: small.width - 300.0,
    height: small.height - 150.0,
  }));
  d.click_id("nav-explore");
  fill_explore(&mut d);
  d.advance(SETTLE);
  d.leave();
  d.snap_crop("explore-start", whole);
  let trending = d.app.ui.home.trending.clone();
  let last = trending.last().expect("a song").title_text().to_string();
  turn_to_the_end(&mut d, "explore-chart");
  assert!(whole_before(&mut d, &last, small.width), "{last}");
  d.leave();
  d.snap_crop("explore-end", whole);
}

/// The two styles of the progress bar and of the cover, apart, in the bar, in the compact window and in the expanded
/// player, and their rows in the settings.
#[test]
#[ignore]
fn bar_styles() {
  use riff_app::prefs_visual::{VisualChoice, VisualMessage};
  let mut d = Driver::new("bar_styles", drive_app());
  let choose = |d: &mut Driver, key, value: &str| {
    let message = VisualMessage::Choice(key, value.to_string());
    d.send(Message::Settings(SettingsMessage::Visual(message)));
  };
  for (progress, cover) in [
    ("straight", "normal"),
    ("wavy", "normal"),
    ("straight", "animated"),
    ("wavy", "animated"),
  ] {
    choose(&mut d, VisualChoice::BarProgress, progress);
    choose(&mut d, VisualChoice::BarCover, cover);
    assert_eq!(d.app.wavy_progress_on(), progress == "wavy");
    assert_eq!(d.app.m3_cover_on(), cover == "animated");
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      d.resize(size);
      d.advance(SETTLE);
      d.leave();
      let name = format!("{progress}-{cover}-{}", size.height);
      d.snap_crop(&name, Rectangle::with_size(size));
    }
    d.resize(SIZE);
    d.send(Message::Ui(UiMessage::ExpandPlayer));
    d.advance(SETTLE);
    d.snap(&format!("{progress}-{cover}-expanded"));
    d.escape();
    d.advance(SETTLE);
    d.send(Message::ToggleMiniMode);
    let mini = Size::new(420.0, 160.0);
    d.resize(mini);
    d.advance(SETTLE);
    d.snap_crop(
      &format!("{progress}-{cover}-compact"),
      Rectangle::with_size(mini),
    );
    d.send(Message::ToggleMiniMode);
    d.resize(SIZE);
    d.advance(SETTLE);
  }
  for lang in ["en", "fr"] {
    d.app.i18n = Arc::new(I18n::load(lang, Path::new("absent")));
    d.send(Message::Navigate(Screen::Settings));
    d.send(Message::Settings(SettingsMessage::OpenCategory(
      Category::Appearance,
    )));
    d.advance(SETTLE);
    d.wheel(NEUTRAL, -40.0);
    d.advance(SETTLE);
    d.leave();
    d.snap(&format!("settings-{lang}"));
  }
  // A click on a button of the row is enough.
  assert!(d.app.wavy_progress_on() && d.app.m3_cover_on());
  d.click_text("Droite");
  assert!(!d.app.wavy_progress_on() && d.app.m3_cover_on());
  d.click_text("Normale");
  assert!(!d.app.m3_cover_on());
}

/// Ctrl and `+`, `-`, `0` or the wheel change the size of the interface; the page under the pointer stays where it is.
#[test]
#[ignore]
fn interface_size() {
  use keyboard::Modifiers;
  let mut d = Driver::new("interface_size", drive_app());
  d.send(Message::Navigate(Screen::Liked));
  d.advance(SETTLE);
  let press = |d: &mut Driver, typed: &str| {
    let key = keyboard::Key::Character(typed.into());
    d.stroke(key.clone(), key, Modifiers::CTRL)
  };
  assert_eq!(d.app.settings.ui_scale, 105);
  // "=" is the key of "+" without Shift.
  for (typed, percent) in [
    ("=", 110),
    ("+", 115),
    ("-", 110),
    ("0", 105),
    ("-", 100),
    ("0", 105),
  ] {
    press(&mut d, typed);
    assert_eq!(d.app.settings.ui_scale, percent, "Ctrl and {typed}");
  }
  let key = keyboard::Key::Character("+".into());
  d.stroke(key.clone(), key, Modifiers::empty());
  assert_eq!(d.app.settings.ui_scale, 105, "without Ctrl");

  let page = d.visible_texts();
  d.hold(Modifiers::CTRL);
  d.wheel(NEUTRAL, 2.0);
  assert_eq!(d.app.settings.ui_scale, 115);
  d.wheel(NEUTRAL, -3.0);
  assert_eq!(d.app.settings.ui_scale, 100);
  press(&mut d, "0");
  assert_eq!(d.visible_texts(), page, "the page did not scroll");
  d.hold(Modifiers::empty());
  d.wheel(NEUTRAL, -3.0);
  assert_eq!(d.app.settings.ui_scale, 105);
  assert_ne!(d.visible_texts(), page, "without Ctrl the wheel scrolls");

  let saved = d
    .take_effects()
    .into_iter()
    .filter(|effect| matches!(effect, Effect::SaveSettings(_)))
    .count();
  assert!(saved >= 8, "each change is written: {saved}");
}

/// A YouTube thumbnail, 4:3 with a black band above and below its 16:9 picture, fills the covers without its bands.
/// The expanded player shows the larger one, `maxresdefault.jpg`, cut to a square at the size it is drawn.
/// `RIFF_REAL_THUMBNAIL=<file>`: a real `hqdefault.jpg` in place of the painted one, `RIFF_REAL_LARGE=<file>`: a real
/// `maxresdefault.jpg`.
#[test]
#[ignore]
fn youtube_thumbnail() {
  // A picture of `width` x `height` with a black band of `band` pixels above and below.
  let thumbnail = |variable: &str, width: u32, height: u32, band: u32| {
    if let Some(path) = std::env::var_os(variable) {
      return std::fs::read(path).expect("reading the thumbnail");
    }
    let picture = image::RgbImage::from_fn(width, height, |x, y| {
      image::Rgb(if (band..height - band).contains(&y) {
        let checked = (x * 40 / width + y * 30 / height) % 2;
        [220, (x * 240 / width) as u8, (checked * 200) as u8]
      } else {
        [0, 0, 0]
      })
    });
    let mut jpeg = std::io::Cursor::new(Vec::new());
    picture
      .write_to(&mut jpeg, image::ImageFormat::Jpeg)
      .expect("encoding");
    jpeg.into_inner()
  };
  let bytes = thumbnail("RIFF_REAL_THUMBNAIL", 480, 360, 45);
  let large = thumbnail("RIFF_REAL_LARGE", 1280, 720, 0);
  let url = "https://i.ytimg.com/vi/x/hqdefault.jpg";
  let mut app = drive_app();
  let mut track = app.player.current.clone().expect("a track");
  track.cover = Some(url.to_string());
  track.thumbnail = Some(url.to_string());
  app.player.current = Some(track);
  for size in [SIZE_ROW, SIZE_CARD, SIZE_HERO] {
    let decoded = riff_app::images::decode(&bytes, size).expect("decoding");
    let (width, height) = if size == SIZE_ROW { (1, 1) } else { (16, 9) };
    let off = (decoded.width * height).abs_diff(decoded.height * width);
    assert!(off <= 16, "{size}: the picture alone");
    app.images.insert(ImageKey::new(url, size), decoded);
  }
  let mut d = Driver::new("youtube_thumbnail", app);
  d.app.settings.side_panel = SidePanel::Lyrics;
  d.advance(SETTLE);
  d.snap_crop("bar-and-column", Rectangle::with_size(SIZE));
  d.send(Message::Ui(UiMessage::ExpandPlayer));
  // What the blur worker of the app would answer.
  let key = d.app.immersive_bg_key().expect("the colors of the cover");
  let cover = riff_app::images::decode(&bytes, SIZE_CARD).expect("decoding");
  let colors = blur::compute(cover.width, cover.height, &cover.rgba, &key);
  d.app.blur_ready(&key, colors);
  d.app.sync_layers(d.app.now);
  d.advance(SETTLE);
  d.app.sync_layers(d.app.now);
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    d.resize(size);
    d.advance(SETTLE);
    // Until the large one arrives, the cover of the bar.
    d.snap_crop(
      &format!("waiting-{}", size.height),
      Rectangle::with_size(size),
    );
    let key = ImageKey::new(url, d.app.expanded_cover_size());
    assert!(d.app.wanted_images().contains(&key), "{key:?}");
    let decoded = riff_app::images::decode(&large, key.size).expect("decoding");
    assert_eq!(decoded.width, decoded.height, "a square");
    d.send(Message::ImageLoaded(key, Ok(decoded.into())));
    d.snap_crop(
      &format!("expanded-{}", size.height),
      Rectangle::with_size(size),
    );
  }
  d.escape();
  d.advance(SETTLE);
  d.app.sync_layers(d.app.now);
  assert!(
    d.app.immersive_bg_key().is_none() && d.app.visuals.immersive_bg.current.is_none(),
    "for the pane only"
  );
}

/// The home and a list at the two sizes of a desk screen.
#[test]
#[ignore]
fn home_sizes() {
  let mut d = Driver::new("home_sizes", drive_app());
  for size in [SIZE, Size::new(2560.0, 1440.0)] {
    d.resize(size);
    for (screen, name) in [(Screen::Home, "home"), (Screen::Liked, "liked")] {
      d.send(Message::Navigate(screen));
      d.advance(SETTLE);
      d.leave();
      d.snap_crop(
        &format!("{name}-{}", size.width),
        Rectangle::with_size(size),
      );
    }
  }
}

#[test]
#[ignore]
fn interface_font() {
  let mut d = Driver::new("interface_font", drive_app());
  open_settings(&mut d);
  d.click_text("General");
  d.leave();
  d.snap("general-page");
  d.click_id("settings-ui-font");
  d.snap("font-list-open");
  // The reduced PNG blurs small text: the open list at full resolution.
  let list = d.bounds("settings-ui-font");
  d.snap_crop(
    "font-list-crop",
    Rectangle::new(
      Point::new(list.x, list.y),
      Size::new(list.width, 6.0 * 40.0 + list.height),
    ),
  );
  d.take_effects();
  // Verdana is the last of the six fonts of the list (`UI_FONTS` of `prefs.rs`).
  d.pick("settings-ui-font", 5, 6);
  d.leave();
  d.snap("font-verdana-chosen");
  assert_eq!(d.app.settings.ui_font, UiFont::Verdana);
  let saved = d
    .take_effects()
    .into_iter()
    .find_map(|effect| match effect {
      Effect::SaveSettings(settings) => Some(settings),
      _ => None,
    });
  let saved = saved.expect("choosing a font emits SaveSettings");
  assert_eq!(saved.ui_font, UiFont::Verdana);
}

/// Pixels that differ between two snapshots in the ring around `center` (logical coordinates), outside the button
/// itself (`BUTTON_HALF`) and up to `RING_HALF`: where a tooltip is drawn. The tooltip overlay is not part of the
/// widget tree that `iced_selector` walks, so its text cannot be asserted. The PNGs are reduced: the ring follows.
fn changed_in_ring(before: &Path, after: &Path, center: Point) -> usize {
  let before = image::open(before).expect("reading the PNG").into_rgba8();
  let after = image::open(after).expect("reading the PNG").into_rgba8();
  assert_eq!(before.dimensions(), after.dimensions());
  let scale = before.width() as f32 / SIZE.width;
  let center = Point::new(center.x * scale, center.y * scale);
  let (button, ring) = (BUTTON_HALF * scale, RING_HALF * scale);
  before
    .enumerate_pixels()
    .filter(|(x, y, pixel)| {
      let (dx, dy) = ((*x as f32 - center.x).abs(), (*y as f32 - center.y).abs());
      dx <= ring && dy <= ring && (dx > button || dy > button) && after.get_pixel(*x, *y) != *pixel
    })
    .count()
}

#[test]
#[ignore]
fn tooltips() {
  let mut d = Driver::new("tooltips", drive_app());
  d.hover(NEUTRAL);
  let baseline = d.snap("no-hover");
  let targets = [
    ("shuffle", "bar-shuffle"),
    ("queue", "bar-queue"),
    ("lyrics", "bar-lyrics"),
    ("like", "bar-like"),
    ("mini-player", "top-mini-player"),
    ("settings", "sidebar-settings"),
  ];
  for (name, id) in targets {
    let point = d.center(id);
    // The tooltip of `iced` has no delay: it opens with the first pointer event over the button.
    d.hover(NEUTRAL);
    d.advance(Duration::from_millis(300));
    let control = d.snap(&format!("control-{name}"));
    d.hover(point);
    d.advance(Duration::from_millis(300));
    let shot = d.snap(&format!("tooltip-{name}"));
    // Animations (wave, progress) change pixels between any two snapshots: the pointer-free one sets the noise.
    let noise = changed_in_ring(&baseline, &control, point);
    let changed = changed_in_ring(&baseline, &shot, point);
    println!("{name}: {changed} pixels changed around the button, {noise} without a tooltip");
    // The PNGs are reduced, so a ring holds a fraction of the logical pixels.
    let scale = image::image_dimensions(&baseline).expect("PNG size").0 as f32 / SIZE.width;
    assert!(
      changed as f32 > noise as f32 + TOOLTIP_PIXELS * scale * scale,
      "no tooltip drawn over the {name} button"
    );
  }
}

#[test]
#[ignore]
fn focus_outlines() {
  let mut d = Driver::new("focus_outlines", drive_app());
  d.leave();
  d.snap("no-focus");
  assert_eq!(d.focused_ordinal(), None);
  for step in 1..=4 {
    d.tab(false);
    assert!(
      d.take_effects()
        .iter()
        .any(|effect| matches!(effect, Effect::FocusNext { .. })),
      "Tab asks for the next focus"
    );
    d.snap(&format!("tab-{step}"));
    assert_eq!(
      d.focused_ordinal(),
      Some(step - 1),
      "Tab {step} focuses the next control"
    );
  }
  d.tab(true);
  d.snap("shift-tab");
  assert_eq!(
    d.focused_ordinal(),
    Some(2),
    "Shift+Tab goes back one control"
  );
}

#[test]
#[ignore]
fn data_folder() {
  let mut d = Driver::new("data_folder", drive_app());
  open_settings(&mut d);
  d.click("Storage");
  d.leave();
  d.snap("storage-page");
  d.take_effects();
  // "Change" of the music folder is the first one of the page (the download folder comes after).
  d.click_text_nth("Change", 0);
  let picks: Vec<_> = d
    .take_effects()
    .into_iter()
    .filter(|effect| {
      matches!(
        effect,
        Effect::PickDataFolder(FolderKind::Data { move_data: true })
      )
    })
    .collect();
  assert_eq!(picks.len(), 1, "Change asks for a folder with the move");

  let kind = FolderKind::Data { move_data: true };
  // (a) A data file is locked since startup.
  d.send(Message::Manage(ManageMessage::FolderChanged(
    kind,
    Err("Restart Riff before moving its data".to_string()),
  )));
  d.leave();
  d.snap("refused-locked-file");
  assert!(!d.app.ui.manage.storage.restart_needed);

  // (b) `RIFF_DATA_DIR` is set.
  d.send(Message::Manage(ManageMessage::FolderChanged(
    kind,
    Err("This instance has its own data folder".to_string()),
  )));
  d.snap("refused-own-data-folder");
  assert!(!d.app.ui.manage.storage.restart_needed);

  // (c) The move succeeded.
  d.send(Message::Manage(ManageMessage::FolderChanged(
    kind,
    Ok(r"D:\Music\Riff moved".to_string()),
  )));
  d.snap("moved");
  assert_eq!(d.app.ui.manage.storage.data_dir, r"D:\Music\Riff moved");
  assert!(d.app.ui.manage.storage.restart_needed);

  // A Windows path has nowhere to wrap: it breaks anywhere instead of running under the buttons.
  let long = format!("D:{}", r"\Musique".repeat(24));
  d.send(Message::Manage(ManageMessage::FolderChanged(
    kind,
    Ok(long.clone()),
  )));
  d.snap("long-path");
  let texts = d.visible_texts();
  let height = |wanted: &str| {
    let found = texts.iter().find(|(text, _)| text == wanted);
    found.expect("text of the page").1.height
  };
  assert!(
    height(&long) > 3.0 * height("Music folder"),
    "{}",
    height(&long)
  );
}

const LONG_ARTIST: &str = "The Extraordinarily Long Named Orchestra of the Northern Lights";

#[test]
#[ignore]
fn local_unknown_duration() {
  let mut app = library_app();
  app.data.local_files[0].duration = None;
  let mut d = Driver::new("local_unknown_duration", app);
  d.send(Message::Navigate(Screen::Library));
  d.advance(SETTLE);
  d.snap("my-files");
  let texts = d.visible_texts();
  assert!(
    texts.iter().any(|(text, _)| text == "3:21"),
    "the rows are shown: {texts:?}"
  );
  assert!(texts.iter().all(|(text, _)| text != "0:00"), "{texts:?}");
}

/// The pills of the track are all in sight in "Sound", on as many rows as they need. In a window too small for the tabs
/// of the expanded player, the wheel moves their row.
#[test]
#[ignore]
fn track_pills_wheel() {
  let mut d = Driver::new("track_pills_wheel", drive_app());
  d.click_text("Midnight City 1");
  let small = Size::new(1000.0, 700.0);
  d.resize(small);
  d.click_id("expanded-tab-sound");
  d.advance(SETTLE);
  d.leave();
  let starting = |d: &mut Driver, start: &str| -> Vec<Rectangle> {
    let names = d.visible_names();
    names
      .into_iter()
      .filter(|(name, _)| name.starts_with(start))
      .map(|(_, bounds)| bounds)
      .collect()
  };
  let views = d.bounds("expanded-views");
  let pills = starting(&mut d, "track-pill");
  assert_eq!(pills.len(), 7);
  assert!(
    pills.iter().all(|pill| pill.is_within(&views)),
    "{pills:?} in {views:?}"
  );
  d.snap_crop("pills", Rectangle::with_size(small));

  d.app.i18n = Arc::new(I18n::load("fr", Path::new("absent")));
  d.resize(Size::new(520.0, 540.0));
  d.advance(SETTLE);
  let resting = starting(&mut d, "expanded-tab");
  let over = resting[0].center();
  d.wheel(over, -4.0);
  d.advance(SETTLE);
  let turned = starting(&mut d, "expanded-tab");
  d.snap("tabs-wheeled");
  assert!(turned[1].x < resting[1].x, "{turned:?} after {resting:?}");
  assert_eq!(turned[1].y, resting[1].y);
  d.wheel(over, 40.0);
  d.advance(SETTLE);
  assert_eq!(
    starting(&mut d, "expanded-tab"),
    resting,
    "back to the start"
  );
}

/// Every tab, button and key of the expanded player changes its view and never closes it; the column under it stays.
#[test]
#[ignore]
fn expanded_views() {
  let mut d = Driver::new("expanded_views", drive_app());
  let small = Size::new(1280.0, 720.0);
  d.click_text("Midnight City 1");
  d.advance(SETTLE);
  let column = d.app.side_shown();
  assert_eq!(d.app.seen_view(), SidePanel::Next);
  for (button, view, name) in [
    ("expanded-tab-lyrics", SidePanel::Lyrics, "lyrics"),
    ("expanded-tab-sound", SidePanel::Sound, "sound"),
    ("expanded-tab-jam", SidePanel::Jam, "jam"),
    ("expanded-tab-next", SidePanel::Next, "next"),
    ("bar-lyrics", SidePanel::Lyrics, ""),
    ("bar-lyrics", SidePanel::Lyrics, ""),
    ("bar-queue", SidePanel::Next, ""),
    ("bar-queue", SidePanel::Next, ""),
    ("bar-sound", SidePanel::Sound, ""),
    ("bar-sound", SidePanel::Sound, ""),
    ("bar-jam", SidePanel::Jam, ""),
    ("bar-queue", SidePanel::Next, ""),
  ] {
    // The column under the pane has the same buttons in its bar: the last one drawn is on top.
    let at = d
      .visible_names()
      .into_iter()
      .rev()
      .find(|(found, _)| found == button)
      .map(|(_, bounds)| bounds.center())
      .unwrap_or_else(|| panic!("no {button}"));
    d.hover(at);
    d.press();
    d.release();
    d.advance(SETTLE);
    assert!(d.app.ui.expanded.open, "{button} closed the pane");
    assert_eq!(d.app.seen_view(), view, "{button}");
    assert_eq!(d.app.side_shown(), column, "{button}: the column");
    assert!(!d.app.sound_window_open(), "{button}: a tab, no window");
    if name.is_empty() {
      continue;
    }
    d.leave();
    for size in [SIZE, small] {
      d.resize(size);
      d.advance(SETTLE);
      d.snap_crop(
        &format!("{name}-{}", size.height),
        Rectangle::with_size(size),
      );
    }
    d.resize(SIZE);
    d.advance(SETTLE);
  }
  // The letter L, then the entries of the "…" menu.
  let key = keyboard::Key::Character("l".into());
  d.stroke(key.clone(), key, keyboard::Modifiers::empty());
  assert!(d.app.ui.expanded.open && d.app.seen_view() == SidePanel::Lyrics);
  d.send(Message::AudioPrefs(AudioMessage::Open));
  assert!(d.app.ui.expanded.open && d.app.seen_view() == SidePanel::Sound);
  d.send(Message::Jam(JamMessage::TogglePanel));
  assert!(d.app.ui.expanded.open && d.app.seen_view() == SidePanel::Jam);

  // The views start and end with the cover, the title is under it.
  let views = d.bounds("expanded-views");
  let last = |d: &mut Driver, id: &str| {
    let names = d.visible_names();
    names.into_iter().rev().find(|(name, _)| name == id)
  };
  let (_, dislike) = last(&mut d, "bar-dislike").expect("beside the heart");
  assert!(dislike.y > views.y + views.height, "{dislike:?}");
  let texts = d.visible_texts();
  let (_, title) = texts
    .iter()
    .rev()
    .find(|(text, _)| text == "Midnight City 1")
    .expect("the title");
  assert!(title.x < views.x && title.y > views.y + views.height);

  d.escape();
  d.advance(SETTLE);
  assert!(!d.app.ui.expanded.open);
  assert_eq!(d.app.seen_view(), column);
  d.send(Message::Ui(UiMessage::ExpandPlayer));
  d.advance(SETTLE);
  assert_eq!(d.app.seen_view(), SidePanel::Jam, "its last tab");
}

/// The expanded player from the smallest window to a wide low one: nothing covers anything else.
#[test]
#[ignore]
fn expanded_small() {
  let mut d = Driver::new("expanded_small", drive_app());
  d.click_text("Midnight City 1");
  d.send(Message::Ui(UiMessage::ExpandPlayer));
  d.advance(SETTLE);
  for (width, height) in [
    (640.0, 420.0),
    (800.0, 540.0),
    (800.0, 900.0),
    (1000.0, 600.0),
    (1280.0, 540.0),
  ] {
    let size = Size::new(width, height);
    d.resize(size);
    for (view, name) in [(SidePanel::Next, "next"), (SidePanel::Lyrics, "lyrics")] {
      if d.app.seen_view() != view {
        d.send(Message::Ui(UiMessage::Side(view)));
      }
      d.advance(SETTLE);
      d.snap_crop(
        &format!("{width}x{height}-{name}"),
        Rectangle::with_size(size),
      );
    }
  }
}

/// The full-screen lyrics in a small or low window: nothing covers anything else.
#[test]
#[ignore]
fn karaoke_small() {
  use riff_app::lyrics::tvk::TvkMessage;
  use riff_app::lyrics::update::LyricsMessage;
  let mut d = Driver::new("karaoke_small", drive_app());
  let track = d.app.player.current.as_mut().expect("a playing track");
  track.title = Some("A rather long title that needs two lines (Extended Remix)".to_string());
  d.send(Message::Lyrics(LyricsMessage::OpenTvk));
  d.advance(SETTLE);
  for (width, height) in [
    (640.0, 420.0),
    (800.0, 540.0),
    (1280.0, 540.0),
    (1280.0, 720.0),
    (1920.0, 1080.0),
  ] {
    let size = Size::new(width, height);
    d.resize(size);
    for name in ["lyrics", "cover"] {
      d.send(Message::Lyrics(LyricsMessage::Tvk(TvkMessage::Activity)));
      d.advance(SETTLE);
      d.snap_crop(
        &format!("{width}x{height}-{name}"),
        Rectangle::with_size(size),
      );
      d.send(Message::Lyrics(LyricsMessage::Tvk(
        TvkMessage::ToggleCoverMode,
      )));
    }
  }
}

/// Center of the last widget named `name`: the one of the pane, drawn over the window.
fn on_top(d: &mut Driver, name: &str) -> Point {
  d.visible_names()
    .into_iter()
    .rev()
    .find(|(found, _)| found == name)
    .map(|(_, bounds)| bounds.center())
    .unwrap_or_else(|| panic!("no {name}"))
}

/// The expanded player on "Next up", its rise over, as in a real window: animations on.
fn pane_in_motion(scenario: &str) -> Driver {
  let mut app = drive_app();
  app.player.queue = many(60);
  app.player.current = app.player.queue.first().cloned();
  app.player.came_from(Origin::Radio);
  let mut d = Driver::new(scenario, app);
  d.with_motion();
  d.send(Message::Ui(UiMessage::ExpandPlayer));
  d.play(REST);
  assert!(d.app.expanded_open() && d.app.seen_view() == SidePanel::Next);
  d
}

/// Longer than the fade of a hover (180 and 220 ms), really waited for.
const REST: Duration = Duration::from_millis(600);

/// The pointer rests on these buttons: each is entered once, its fade ends, then no image is asked for.
fn rest_on(d: &mut Driver, names: &[&str]) {
  for name in names {
    let at = on_top(d, name);
    // The move enters the button; the redraws that follow must not enter it again.
    d.hover(at);
    let played = d.play(REST);
    assert_eq!(played.entered, 0, "{name} entered again: {played:?}");
    assert!(
      played.still > Duration::from_millis(100),
      "{name} still asks for images: {played:?}"
    );
  }
}

/// The buttons of the expanded player, then those of the right column, under a still pointer.
#[test]
#[ignore]
fn resting_pointer() {
  let mut d = pane_in_motion("resting_pointer");
  rest_on(&mut d, &["next-refresh", "bar-like", "bar-next"]);
  d.escape();
  d.play(REST);
  assert!(!d.app.expanded_shown());
  d.send(Message::Ui(UiMessage::Side(SidePanel::Next)));
  d.play(REST);
  rest_on(&mut d, &["next-refresh", "bar-like", "bar-next"]);
}

/// Scrolls "Next up" under `list`, then rests on the buttons and lets two songs pass: the list stays where it was.
fn stays_scrolled(d: &mut Driver, list: Point) {
  for _ in 0..5 {
    d.wheel(list, -4.0);
    d.play(Duration::from_millis(100));
  }
  let offset = d.app.ui.list(ListId::Queue).offset;
  let seen = |d: &mut Driver| next_up_row(d, 0);
  assert!(offset > 300.0 && !seen(d), "{offset}");
  for name in ["next-refresh", "bar-like", "bar-next"] {
    let at = on_top(d, name);
    d.hover(at);
    d.play(REST);
    assert_eq!(d.app.ui.list(ListId::Queue).offset, offset, "{name}");
    assert!(!seen(d), "{name}: back at the top");
  }
  for _ in 0..2 {
    d.press();
    d.release();
    d.play(REST);
    assert_eq!(d.app.ui.list(ListId::Queue).offset, offset, "next song");
    assert!(!seen(d), "next song: back at the top");
  }
}

/// Whether the row of the song that plays in `after` more songs is on screen.
fn next_up_row(d: &mut Driver, after: usize) -> bool {
  let title = d.app.player.up_next()[after].title_text().to_string();
  shown(d, &title)
}

/// A song clicked far down "Next up": the list does not move under the pointer, the songs before it stay, and the next
/// ones are followed.
#[test]
#[ignore]
fn next_up_jump() {
  let mut d = pane_in_motion("next_up_jump");
  let list = d.bounds("expanded-views").center();
  d.snap("first-song");
  for _ in 0..7 {
    d.wheel(list, -4.0);
    d.play(Duration::from_millis(100));
  }
  let offset = d.app.ui.list(ListId::Queue).offset;
  assert!(offset > 600.0, "{offset}");
  d.hover(list);
  d.press();
  d.release();
  d.play(REST);
  let index = d.app.player.index.expect("playing");
  assert!(index > 10, "{index}");
  assert_eq!(d.app.ui.list(ListId::Queue).offset, offset);
  let title = |d: &Driver, at: usize| d.app.player.queue[at].title_text().to_string();
  for at in [index - 1, index, index + 1] {
    let title = title(&d, at);
    assert!(shown(&mut d, &title), "{title}");
  }
  d.snap("clicked-far-down");
  for _ in 0..12 {
    d.click_id("bar-next");
    d.play(Duration::from_millis(50));
    let playing = title(&d, d.app.player.index.expect("playing"));
    assert!(shown(&mut d, &playing), "{playing} is followed");
  }
  d.snap("followed");
}

/// "Next up" stays where it was scrolled, in the expanded player and in the right column, and starts on the song that
/// plays when one opens over the other.
#[test]
#[ignore]
fn next_up_scroll() {
  let mut d = pane_in_motion("next_up_scroll");
  let list = d.bounds("expanded-views").center();
  stays_scrolled(&mut d, list);
  d.escape();
  d.play(REST);
  d.send(Message::Ui(UiMessage::Side(SidePanel::Next)));
  d.play(REST);
  assert!(next_up_row(&mut d, 0));
  let refresh = on_top(&mut d, "next-refresh");
  stays_scrolled(&mut d, Point::new(refresh.x, refresh.y + 300.0));
  d.send(Message::Ui(UiMessage::ExpandPlayer));
  d.play(REST);
  assert!(next_up_row(&mut d, 0), "the pane opens on the song");
  // The column under it lists the same songs, from the one that plays.
  stays_scrolled(&mut d, list);
  d.escape();
  d.play(REST);
  d.snap("column-after-the-pane");
  assert!(next_up_row(&mut d, 0), "the column too, once it is back");
}

/// A mix of the home, its page and that of the liked songs, at both sizes.
#[test]
#[ignore]
fn mix_page() {
  let mut app = drive_app();
  app.data.daily_mixes = Some(DailyMixes {
    day: Some("2026-12-22".to_string()),
    mixes: vec![DailyMix {
      id: Some("daily-mix-1".to_string()),
      title: Some("Daily Mix 1".to_string()),
      artists: vec!["M83".to_string(), "The Weeknd".to_string()],
      tracks: app.data.favorites[12..24].to_vec(),
      ..DailyMix::default()
    }],
  });
  app.data.favorites.truncate(18);
  let mut d = Driver::new("mix_page", app);
  for (size, tag) in [(SIZE, "1080"), (Size::new(1280.0, 720.0), "720")] {
    d.resize(size);
    for (message, name) in [
      (Message::Ui(UiMessage::OpenMix(0)), "mix"),
      (Message::Navigate(Screen::Liked), "liked"),
    ] {
      d.send(message);
      d.advance(SETTLE);
      d.snap_crop(&format!("{name}-{tag}"), Rectangle::with_size(size));
    }
  }
  // The heart of a row, under the pointer: the song joins the liked ones, and the row says it.
  d.resize(SIZE);
  d.send(Message::Ui(UiMessage::OpenMix(0)));
  d.advance(SETTLE);
  let song = d.app.ui.album.tracks[8].clone();
  assert!(!d.app.data.is_favorite(&song));
  let row = column_row(&mut d, song.title_text());
  d.hover(row);
  d.advance(SETTLE);
  d.click_id("row-like-8");
  assert!(d.app.data.is_favorite(&song));
  d.advance(SETTLE);
  d.snap("mix-liked-song");
  d.right_click(row);
  assert!(
    menu_labels(&d)
      .iter()
      .any(|label| label == "Add to playlist")
  );
  d.escape();
  // Ctrl and a click select it.
  d.hold(keyboard::Modifiers::CTRL);
  d.hover(row);
  d.press();
  d.release();
  d.hold(keyboard::Modifiers::empty());
  assert_eq!(d.app.ui.selection.len(), 1);
  d.send(Message::Ui(UiMessage::ClearSelection));

  // The same songs as a record: neither covers on the rows, nor images asked for them.
  d.app.ui.album.album.kind = Some("album".to_string());
  assert!(!d.app.ui.album.is_mix());
  let rows = |d: &Driver| {
    let wanted = d.app.wanted_images();
    let tracks = &d.app.ui.album.tracks;
    let covers: Vec<_> = tracks
      .iter()
      .filter_map(|track| d.app.cover_of(track))
      .collect();
    wanted
      .iter()
      .filter(|key| key.size == SIZE_ROW && covers.contains(&key.url))
      .count()
  };
  d.app.data.playlists.clear();
  assert_eq!(rows(&d), 0);
  d.leave();
  d.advance(SETTLE);
  d.snap("album");
}

/// Every cover of the home, and "Next up" with songs Riff chose, in the column and in the expanded player.
#[test]
#[ignore]
fn chosen_covers() {
  let mut app = drive_app();
  let mut row = engine_row();
  row.source = Some(SOURCE_TASTE.to_string());
  app.data.song_mixes = Some(row);
  app.data.daily_mixes = Some(DailyMixes {
    day: Some("2026-12-22".to_string()),
    mixes: (1..=3)
      .map(|n| DailyMix {
        id: Some(format!("daily-mix-{n}")),
        title: Some(format!("Daily Mix {n}")),
        artists: vec!["Justice".to_string(), "Air".to_string()],
        tracks: app.data.favorites[n..n + 12].to_vec(),
        ..DailyMix::default()
      })
      .collect(),
  });
  let now = &mut app.ui.home.now.list;
  now.tracks = app.data.favorites[0..16].to_vec();
  now.columns = [Said::Morning, Said::Liked, Said::Repeat, Said::Daily]
    .into_iter()
    .enumerate()
    .map(|(at, reason)| NowColumn {
      range: at * 4..at * 4 + 4,
      reason,
    })
    .collect();
  let mut d = Driver::new("chosen_covers", app);
  d.advance(SETTLE);
  d.snap("home");
  d.app.player.came_from(Origin::Autoplay);
  d.click_id("bar-queue");
  d.advance(SETTLE);
  for (size, tag) in [(SIZE, "1080"), (Size::new(1280.0, 720.0), "720")] {
    d.resize(size);
    d.advance(SETTLE);
    d.snap_crop(&format!("column-{tag}"), Rectangle::with_size(size));
    d.send(Message::Ui(UiMessage::ExpandPlayer));
    d.advance(SETTLE);
    d.snap_crop(&format!("pane-{tag}"), Rectangle::with_size(size));
    d.escape();
    d.advance(SETTLE);
  }
}

#[test]
#[ignore]
fn home_title_menus() {
  let mut app = drive_app();
  // Its titles repeat those of "Jump back in".
  app.data.song_mixes = None;
  let mut d = Driver::new("home_title_menus", app);
  d.advance(SETTLE);
  let title = |track: &Track| track.title_text().to_string();

  let recent = title(d.app.recent_tracks()[0]);
  d.right_click_text(&recent);
  d.snap("jump-back-in");
  d.click_text("Play next");
  assert_eq!(next_up(&d)[0], recent);

  // Not in the history, so not twice on the page.
  let trending = title(&d.app.ui.home.trending[3]);
  d.right_click_text(&trending);
  d.snap("trending");
  d.click_text("Play next");
  assert_eq!(next_up(&d)[0], trending);

  // The Menu key on a focused tile, as Shift+F10.
  d.leave();
  // Escape drops the focus: each try counts its Tabs from the start.
  let found = (1..40).any(|count| {
    d.escape();
    (0..count).for_each(|_| d.tab(false));
    d.key(keyboard::Key::Named(key::Named::ContextMenu), None);
    d.app.menu.as_ref().is_some_and(|menu| {
      menu.items.iter().any(|item| {
        matches!(&item.message, Message::Ui(UiMessage::Track(track, _)) if title(track) == recent)
      })
    })
  });
  assert!(found, "no menu of {recent:?} from the keyboard");
}

/// The "For you" row of these seeds, sharing its 24 songs.
fn row_of(seeds: &[&str]) -> SongMixes {
  let mut row = song_row();
  let share = row.tracks.len() / seeds.len();
  row.because = row
    .tracks
    .iter()
    .enumerate()
    .map(|(n, track)| {
      let id = track.id.clone().expect("id");
      (id, seeds[n / share].to_string())
    })
    .collect();
  row
}

fn six_seeds() -> SongMixes {
  row_of(&["Justice", LONG_ARTIST, "Air", "Daft Punk", "Phoenix", "M83"])
}

/// A row of the engine: four artists, the files of the library, then the others.
fn engine_row() -> SongMixes {
  let mut row = row_of(&[
    "Justice",
    LONG_ARTIST,
    "Air",
    "Daft Punk",
    FROM_LIBRARY,
    "M83",
  ]);
  for track in &row.tracks[20..] {
    row.because.remove(track.id.as_deref().expect("id"));
  }
  row.source = Some(SOURCE_TASTE.to_string());
  row
}

/// 24 songs for the "For you" row, one cover each out of eight.
fn song_row() -> SongMixes {
  let names = [
    "Night Drive",
    "Paper Planes",
    "Slow Motion",
    "Golden Hour",
    "A very long song title that cannot fit its column",
    "Static",
    "Coastline",
    "Afterglow",
  ];
  let tracks = (0..24)
    .map(|n| Track {
      id: Some(format!("song{n:07}")),
      title: Some(format!("{} {}", names[n % names.len()], n + 1)),
      artist: Some(format!("Artist {}", n % 7 + 1)),
      thumbnail: Some(format!("https://covers.invalid/{}.jpg", n % 8)),
      platform: Some("youtube".to_string()),
      ..Track::default()
    })
    .collect();
  SongMixes {
    day: Some("2026-12-22".to_string()),
    source: Some("local".to_string()),
    refresh: 0,
    tracks,
    ..SongMixes::default()
  }
}

/// Where the text is drawn.
fn place(d: &mut Driver, wanted: &str) -> iced::Rectangle {
  d.visible_texts()
    .into_iter()
    .find(|(text, _)| text == wanted)
    .unwrap_or_else(|| panic!("{wanted} is visible"))
    .1
}

/// Both sizes of the ticket.
fn both_sizes(d: &mut Driver, name: &str) {
  for (size, height) in [(SIZE, "1080"), (Size::new(1280.0, 720.0), "720")] {
    d.resize(size);
    d.snap(&format!("{name}-{height}"));
  }
  d.resize(SIZE);
}

/// The listening log and the reserve are read, empty: the engine can start.
fn engine_reads(d: &mut Driver) {
  d.send(Message::ListenLogRead(Box::new(Read {
    log: ListenLog::new(7),
    dirty: false,
  })));
  let reserve = Reserve::load(&nowhere().join("neighbours.json"), 0);
  d.send(Message::Neighbours(Reply::Loaded(Box::new(reserve))));
}

fn nowhere() -> std::path::PathBuf {
  std::env::temp_dir().join(format!("riff-drive-none-{}", std::process::id()))
}

/// Runs the task the engine was given and hands its answer back.
fn engine_answers(d: &mut Driver) {
  let effects = d.take_effects();
  assert!(engine_does(d, effects), "the engine is asked");
}

/// Runs the tasks among `effects`, then those that follow, until the engine has nothing left to do.
fn engine_settles(d: &mut Driver, effects: Vec<Effect>) {
  let mut effects = effects;
  while engine_does(d, effects) {
    effects = d.take_effects();
  }
}

fn engine_rests(d: &mut Driver) {
  let effects = d.take_effects();
  engine_settles(d, effects);
}

/// Runs the last task among `effects`, if any.
fn engine_does(d: &mut Driver, effects: Vec<Effect>) -> bool {
  let tasks = effects.into_iter().filter_map(|effect| match effect {
    Effect::Taste(job) => Some(*job),
    _ => None,
  });
  let Some(mut job) = tasks.last() else {
    return false;
  };
  for order in &mut job.orders {
    if let Order::Rebuild(input) = order {
      input.dir = nowhere();
    }
  }
  d.send(Message::Taste(Box::new(job.run())));
  true
}

/// Answers the question of "For you" under way with `mixes`.
fn row_arrives(d: &mut Driver, mixes: SongMixes) {
  let day = d
    .app
    .ui
    .home
    .songs_asked
    .as_ref()
    .map(|asked| asked.day.clone());
  d.send(Message::Ui(UiMessage::SongMixesReady {
    token: d.app.ui.home.songs_token,
    mixes: Box::new(SongMixes { day, ..mixes }),
  }));
}

fn song_jobs(d: &mut Driver) -> Vec<riff_app::song_mixes::Job> {
  d.take_effects()
    .into_iter()
    .filter_map(|effect| match effect {
      Effect::GenerateSongMixes(job) => Some(*job),
      _ => None,
    })
    .collect()
}

#[test]
#[ignore]
fn for_you() {
  let mut app = drive_app();
  app.data.song_mixes = Some(engine_row());
  app.data.daily_mixes = Some(DailyMixes {
    day: Some("2026-12-22".to_string()),
    mixes: (1..=3)
      .map(|n| DailyMix {
        id: Some(format!("daily-mix-{n}")),
        title: Some(format!("Daily Mix {n}")),
        artists: vec!["Justice".to_string(), "Air".to_string()],
        tracks: song_row().tracks,
        ..DailyMix::default()
      })
      .collect(),
  });
  let mut d = Driver::new("for_you", app);
  both_sizes(&mut d, "reasons");

  // Four songs per column, under their reason.
  let reason = place(&mut d, "Because you listened to Justice");
  let (first, fourth) = (
    place(&mut d, "Night Drive 1"),
    place(&mut d, "Golden Hour 4"),
  );
  let fifth = place(
    &mut d,
    "A very long song title that cannot fit its column 5",
  );
  assert!(reason.y < first.y);
  assert_eq!(first.x, fourth.x);
  assert!(fourth.y > first.y);
  assert!(fifth.x > first.x);
  assert_eq!(fifth.y, first.y);
  assert!(!shows(&mut d, "Play all"));
  assert!(shows(&mut d, "Daily Mixes") && shows(&mut d, "For you"));

  // A long artist name is cut, the whole line on hover.
  let whole = format!("Because you listened to {LONG_ARTIST}");
  assert!(!shows(&mut d, &whole));
  let cut = d
    .visible_texts()
    .into_iter()
    .find(|(text, _)| text.starts_with("Because you listened to The") && text.ends_with('\u{2026}'))
    .expect("cut header")
    .1;
  // The tooltip is an overlay: its text is read on the picture.
  d.hover(cut.center());
  d.advance(SETTLE);
  d.snap("long-artist-tooltip");
  d.leave();

  d.scroll_row(HomeRow::Songs, 10_000.0);
  d.snap("scrolled-to-the-end");
  assert!(shows(&mut d, "Afterglow 24"));
  assert!(shows(&mut d, "Never played from your library"));
  assert!(shows(&mut d, "More to discover"));
  d.scroll_row(HomeRow::Songs, 0.0);

  // A blocked song leaves and its column closes up.
  d.right_click_text("Paper Planes 2");
  d.snap("song-menu");
  d.click_text("Block track");
  d.leave();
  assert_eq!(d.app.song_tracks().len(), 23);
  assert!(!shows(&mut d, "Paper Planes 2"));
  assert_eq!(place(&mut d, "Slow Motion 3").x, first.x);
  assert!(place(&mut d, "Golden Hour 4").y < fourth.y);
  assert_eq!(
    place(
      &mut d,
      "A very long song title that cannot fit its column 5"
    )
    .x,
    fifth.x
  );
  d.snap("one-blocked");

  d.app.data.song_mixes = Some(row_of(&["Justice", "Air", "Daft Punk"]));
  d.app.data.blocked_tracks.clear();
  d.leave();
  both_sizes(&mut d, "three-seeds");

  d.take_effects();
  d.click_id("home-radio");
  assert_eq!(d.app.player.queue.len(), 24);
  assert!(d.app.player.radio && d.app.player.my_wave);

  d.click_text("Paper Planes 2");
  assert!(d.app.player.radio && !d.app.player.my_wave);
  assert_eq!(d.app.player.queue.len(), 1);
  d.leave();

  // "Refresh" asks the engine, which knows too little here: nothing is sent and the row stays.
  d.take_effects();
  d.send(Message::Ui(UiMessage::HomeRefresh));
  assert!(d.app.ui.home.songs_busy);
  assert_eq!(d.app.song_tracks().len(), 24, "the old row stays");
  engine_reads(&mut d);
  engine_answers(&mut d);
  assert!(!d.app.ui.home.songs_busy);
  assert!(song_jobs(&mut d).is_empty(), "no request");
  assert_eq!(d.app.song_tracks().len(), 24, "too few keeps the row");

  // An empty row: the header and "Radio" stay, nothing jumps while the engine is asked.
  d.app.data.song_mixes = None;
  d.leave();
  both_sizes(&mut d, "empty");
  assert!(shows(&mut d, "For you") && !shows(&mut d, "Golden Hour 4"));
  d.click_id("home-radio");
  assert!(d.app.ui.home.songs_busy && d.app.ui.home.radio_wanted);
  d.leave();
  both_sizes(&mut d, "waiting");
  row_arrives(&mut d, engine_row());
  assert!(d.app.player.my_wave);
  assert_eq!(d.app.player.queue.len(), 24, "played as it arrives");

  // The row of the account: no reason.
  d.app.data.song_mixes = Some(SongMixes {
    source: Some("account".to_string()),
    ..song_row()
  });
  d.leave();
  d.snap("account-row");
  assert!(!shows(&mut d, "Because you listened to Justice"));

  d.send(Message::Ui(UiMessage::NetworkStatus(false)));
  d.leave();
  d.snap("without-network");
  for hidden in ["For you", "Trending now"] {
    assert!(!shows(&mut d, hidden), "{hidden}");
  }
  // The mixes are drawn here: they stay.
  assert!(shows(&mut d, "Daily Mixes"));
  // A row of files of this computer plays without network: it stays.
  let mut files = engine_row();
  files.because.values_mut().for_each(String::clear);
  for track in &mut files.tracks {
    track.platform = Some("local".to_string());
    track.thumbnail = None;
  }
  d.app.data.song_mixes = Some(files);
  d.leave();
  both_sizes(&mut d, "files-without-network");
  assert!(shows(&mut d, "For you") && shows(&mut d, "Never played from your library"));

  d.send(Message::Ui(UiMessage::NetworkStatus(true)));
  assert!(shows(&mut d, "For you"));

  d.app.data.song_mixes = Some(engine_row());
  d.app.i18n = Arc::new(I18n::load("fr", Path::new("absent")));
  d.leave();
  both_sizes(&mut d, "french");
  assert!(shows(&mut d, "Parce que vous avez écouté Justice"));
  assert!(shows(&mut d, "Pour vous"));
  d.scroll_row(HomeRow::Songs, 10_000.0);
  both_sizes(&mut d, "french-end");
  assert!(shows(&mut d, "À découvrir aussi"));
}

/// Artists a search of the card answers, injected.
fn found_artists(d: &mut Driver, names: &[&str]) {
  let items: Vec<serde_json::Value> = names
    .iter()
    .map(|name| {
      let letters: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
      let id = format!("UC{letters:x<22}");
      serde_json::json!({ "kind": "artist", "id": id, "name": name })
    })
    .collect();
  let tag = ReplyTag::StarterSearch {
    token: d.app.ui.home.starter.token,
  };
  let reply = serde_json::json!({ "success": true, "items": items });
  d.send(Message::Ui(UiMessage::Reply(tag, Ok(reply))));
}

fn searches(d: &mut Driver) -> usize {
  d.take_effects()
    .iter()
    .filter(|effect| matches!(effect, Effect::CoreJson { path, .. } if *path == "/api/ytm/search"))
    .count()
}

fn typed(d: &mut Driver, text: &str) {
  for letter in text.chars() {
    let letter = letter.to_string();
    d.key(
      keyboard::Key::Character(letter.as_str().into()),
      Some(&letter),
    );
  }
}

#[test]
#[ignore]
fn newcomer() {
  let mut app = drive_app();
  app.data = UserData::default();
  app.ui.home.trending.clear();
  app.player.queue.clear();
  app.player.index = None;
  app.player.current = None;
  app.playback = Default::default();
  let mut d = Driver::new("newcomer", app);
  both_sizes(&mut d, "card");
  assert!(shows(&mut d, "Pick 3 artists you like"));
  assert!(!d.visible_texts().iter().any(|(text, _)| text == "For you"));

  d.take_effects();
  d.click_id("starter-field");
  typed(&mut d, "just");
  assert_eq!(d.app.ui.home.starter.query, "just");
  assert_eq!(searches(&mut d), 0, "typing asks nothing");
  d.key(keyboard::Key::Named(key::Named::Enter), None);
  assert_eq!(searches(&mut d), 1);
  d.snap("searching");
  found_artists(&mut d, &[]);
  assert!(shows(&mut d, "No artist found"));
  d.click_id("starter-search");
  assert_eq!(searches(&mut d), 1);
  found_artists(
    &mut d,
    &[
      "Justice",
      LONG_ARTIST,
      "Justice League",
      "Justin",
      "Just Jack",
      "Justine",
      "Justus",
    ],
  );
  d.leave();
  both_sizes(&mut d, "results");
  d.click_text("Justice");
  assert!(d.app.ui.home.starter.query.is_empty());
  for name in ["Air", "Simon & Garfunkel"] {
    d.click_id("starter-field");
    typed(&mut d, "a");
    d.click_id("starter-search");
    found_artists(&mut d, &[name]);
    d.click_text(name);
  }
  d.click_id("starter-field");
  typed(&mut d, "x");
  assert!(
    d.app.ui.home.starter.query.is_empty(),
    "three: the field is inert"
  );
  d.leave();
  both_sizes(&mut d, "three-picked");
  d.click_id("starter-remove-1");
  assert_eq!(d.app.starter_picked().len(), 2);
  d.click_id("starter-field");
  typed(&mut d, "air");
  d.click_id("starter-search");
  found_artists(&mut d, &["Air"]);
  d.click_text("Air");

  d.take_effects();
  d.click_text("Create my mixes");
  // The engine knows nothing yet: the radios of the three artists are asked.
  engine_reads(&mut d);
  engine_answers(&mut d);
  let job = song_jobs(&mut d).pop().expect("the radios are asked");
  assert_eq!(job.seeds.len(), 3);
  d.leave();
  d.snap("waiting");
  assert!(shows(&mut d, "For you") && !shows(&mut d, "Pick 3 artists you like"));
  d.send(Message::Ui(UiMessage::SongMixesReady {
    token: job.token,
    mixes: Box::new(SongMixes {
      day: Some(job.day.clone()),
      ..SongMixes::default()
    }),
  }));
  d.leave();
  d.snap("failed");
  assert!(shows(&mut d, "Pick 3 artists you like") && shows(&mut d, "Simon & Garfunkel"));
  d.take_effects();
  d.click_text("Create my mixes");
  engine_answers(&mut d);
  let job = song_jobs(&mut d).pop().expect("asked again");
  d.send(Message::Ui(UiMessage::SongMixesReady {
    token: job.token,
    mixes: Box::new(SongMixes {
      day: Some(job.day.clone()),
      ..row_of(&["Justice", "Simon & Garfunkel", "Air"])
    }),
  }));
  d.leave();
  both_sizes(&mut d, "filled");
  assert!(shows(&mut d, "Because you like Justice"));

  // French, then a narrow window, with the card full of results; keyboard only.
  d.app.data.song_mixes = None;
  d.app.data.starter_artists.clear();
  d.app.i18n = Arc::new(I18n::load("fr", Path::new("absent")));
  d.click_id("starter-field");
  typed(&mut d, "just");
  d.key(keyboard::Key::Named(key::Named::Enter), None);
  found_artists(
    &mut d,
    &["Justice", LONG_ARTIST, "Air", "M83", "Phoenix", "Justin"],
  );
  // From the field: the search button, then the first artist found.
  d.tab(false);
  d.tab(false);
  d.snap("french-focus");
  d.key(keyboard::Key::Named(key::Named::Enter), None);
  assert_eq!(
    d.app.starter_picked().len(),
    1,
    "a result picked by keyboard"
  );
  d.click_id("starter-field");
  typed(&mut d, "a");
  d.click_id("starter-search");
  found_artists(
    &mut d,
    &["Air", LONG_ARTIST, "M83", "Phoenix", "Justin", "Daft Punk"],
  );
  d.leave();
  d.resize(Size::new(760.0, 720.0));
  d.snap("french-narrow");
  d.resize(SIZE);
  d.click_id("starter-close");
  assert!(!shows(&mut d, "Choisissez 3 artistes que vous aimez"));
  assert!(shows(&mut d, "Pour vous"));
}

/// Effects for the account since the last call.
#[cfg(windows)]
fn account_effects(d: &mut Driver) -> Vec<Effect> {
  let mut effects = d.take_effects();
  effects.retain(|effect| {
    matches!(
      effect,
      Effect::YtmSignIn
        | Effect::YtmForget
        | Effect::YtmRate(..)
        | Effect::YtmLikes
        | Effect::YtmVisit(..)
    )
  });
  effects
}

fn shows(d: &mut Driver, wanted: &str) -> bool {
  d.visible_texts()
    .iter()
    .any(|(text, _)| text.contains(wanted))
}

/// A song the simulated account answers with.
#[cfg(windows)]
fn account_song(n: usize) -> serde_json::Value {
  let names = [
    "Proposed Night",
    "Proposed Road",
    "A very long proposed title that cannot fit its column",
  ];
  serde_json::json!({
    "id": format!("prop{n:07}"), "title": format!("{} {n}", names[n % names.len()]),
    "artist": format!("Guest Artist {}", n % 11), "duration": 200, "platform": "ytmusic",
    "thumbnail": format!("https://covers.invalid/{}.jpg", n % 8)
  })
}

/// "For you" read from the account, the setting that opens it once a day and the warning.
#[cfg(windows)]
#[test]
#[ignore]
fn youtube_daily() {
  let mut app = drive_app();
  app.data.song_mixes = None;
  app.settings.ytm_account = true;
  app.settings.ytm_daily = true;
  let mut d = Driver::new("youtube_daily", app);
  engine_reads(&mut d);
  engine_rests(&mut d);
  d.send(Message::Ui(UiMessage::HomeRefresh));
  let effects = d.take_effects();
  let (serial, history) = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::YtmVisit(serial, history) => Some((*serial, *history)),
      _ => None,
    })
    .expect("the page is opened");
  assert!(history);
  // The mixes are drawn again too.
  engine_settles(&mut d, effects);
  let visit = Visit {
    mixes: (0..30).map(account_song).collect(),
    history: Some(Ok(vec![(100..103).map(account_song).collect()])),
  };
  d.send(Message::Manage(ManageMessage::YtmVisited(
    serial,
    Ok(Box::new(visit)),
  )));
  let dir = std::env::temp_dir().join(format!("riff-drive-youtube-{}", std::process::id()));
  std::fs::create_dir_all(&dir).expect("a folder");
  let mut job = d
    .take_effects()
    .into_iter()
    .find_map(|effect| match effect {
      Effect::ImportListens(_, job) => Some(*job),
      _ => None,
    })
    .expect("the history is imported");
  job.dir.clone_from(&dir);
  let done = job.run().map(Box::new);
  d.send(Message::ListenLogImported(ImportFrom::Youtube, done));
  engine_rests(&mut d);
  let _ = std::fs::remove_dir_all(&dir);
  assert!(shows(&mut d, "From YouTube Music"));
  assert_eq!(d.app.data.ytm_sync.home.guests_shown, 16);
  both_sizes(&mut d, "for-you");

  for (lang, prefix) in [("en", ""), ("fr", "fr-")] {
    d.app.i18n = std::sync::Arc::new(I18n::load(lang, Path::new("absent")));
    let label = |key: &str| I18n::load(lang, Path::new("absent")).t(key);
    d.send(Message::CloseMenu);
    if lang == "fr" {
      assert!(shows(&mut d, "Proposés par YouTube Music"));
      d.snap("fr-for-you-1080");
    }
    open_settings(&mut d);
    let search = SettingsMessage::Search("YouTube Account".to_string());
    d.send(Message::Settings(search));
    d.advance(SETTLE);
    assert!(shows(&mut d, &label("Read my account once a day")));
    both_sizes(&mut d, &format!("{prefix}setting"));
    d.take_effects();
    d.click_id("ytm-daily-switch");
    assert!(!d.app.settings.ytm_daily);
    d.click_id("ytm-daily-switch");
    assert!(d.app.settings.ytm_daily);
    assert_eq!(account_effects(&mut d), [], "the switch opens nothing");
    d.send(Message::Settings(SettingsMessage::Search(String::new())));
    d.send(Message::Settings(SettingsMessage::OpenCategory(
      Category::Integrations,
    )));
    d.advance(SETTLE);
    let over = Point::new(d.bounds("settings-close").center_x(), SIZE.height * 0.5);
    for (size, height) in [(SIZE, "1080"), (Size::new(1280.0, 720.0), "720")] {
      d.resize(size);
      d.leave();
      let over = Point::new(
        d.bounds("settings-close").center_x(),
        over.y.min(size.height - 200.0),
      );
      d.wheel(over, -100.0);
      d.advance(SETTLE);
      d.snap(&format!("{prefix}integrations-{height}"));
    }
    d.resize(SIZE);
    d.leave();
    d.wheel(over, -100.0);
    d.advance(SETTLE);

    // The warning, asked again after a sign-out.
    d.take_effects();
    d.click_text(&label("Log out"));
    d.advance(SETTLE);
    d.send(Message::Manage(ManageMessage::YtmForgotten(true)));
    // The archive followed: the engine learns again without what was forgotten.
    d.send(Message::ListensForgotten(true));
    engine_rests(&mut d);
    d.click_text(&label("Sign in to YouTube"));
    d.advance(SETTLE);
    both_sizes(&mut d, &format!("{prefix}warning"));
    d.click_text(&label("Cancel"));
    d.advance(SETTLE);
    d.app.settings.ytm_account = true;
    d.app.settings.ytm_daily = true;
    d.click_id("settings-close");
    d.advance(SETTLE);
    if lang == "en" {
      // The row the sign-out left empty is asked of the engine.
      engine_rests(&mut d);
      assert!(
        !shows(&mut d, "From YouTube Music"),
        "gone with the sign-out"
      );
      // Read again for the French captures.
      d.app.data.ytm_sync.home.history_ms = 0;
      d.app.data.song_mixes = None;
      d.app.ui.home.songs_busy = false;
      d.take_effects();
      d.send(Message::Ui(UiMessage::HomeRefresh));
      let effects = d.take_effects();
      let serial = effects
        .iter()
        .find_map(|effect| match effect {
          Effect::YtmVisit(serial, _) => Some(*serial),
          _ => None,
        })
        .expect("opened again");
      engine_settles(&mut d, effects);
      let visit = Visit {
        mixes: (0..30).map(account_song).collect(),
        history: None,
      };
      d.send(Message::Manage(ManageMessage::YtmVisited(
        serial,
        Ok(Box::new(visit)),
      )));
      engine_rests(&mut d);
    }
  }
}

/// The whole life of the YouTube Music account, the page being simulated: its answers are injected.
#[cfg(windows)]
#[test]
#[ignore]
fn youtube_account() {
  let mut app = drive_app();
  let video = "aaaaaaaaaaa";
  app.player.current.as_mut().expect("a track plays").id = Some(video.to_string());
  app.player.current.as_mut().expect("a track plays").platform = Some("ytmusic".to_string());
  let mut d = Driver::new("youtube_account", app);

  // Not connected: a click on the heart stays here.
  d.click_id("bar-like");
  d.click_id("bar-like");
  assert_eq!(account_effects(&mut d), []);

  open_settings(&mut d);
  // The row is below the fold of its category: found by its name.
  let search = SettingsMessage::Search("YouTube Account".to_string());
  d.send(Message::Settings(search));
  d.advance(SETTLE);
  d.snap("not-connected");
  assert!(shows(&mut d, "Without an account"));

  // The risk first, "Cancel" opens nothing.
  d.click_text("Sign in to YouTube");
  d.advance(SETTLE);
  d.snap("risk");
  assert!(shows(&mut d, "suspend your whole Google account"));
  d.click_text("Cancel");
  d.advance(SETTLE);
  assert_eq!(account_effects(&mut d), []);

  d.click_text("Sign in to YouTube");
  d.advance(SETTLE);
  d.click_text("I understand, sign in");
  assert_eq!(account_effects(&mut d), [Effect::YtmSignIn]);
  d.send(Message::Manage(ManageMessage::YtmSignInEnded(Err(
    PageError::SignInRefused,
  ))));
  d.advance(SETTLE);
  d.snap("refused-by-google");
  assert!(shows(&mut d, "Google refused this sign-in"));

  d.click_text("Sign in to YouTube");
  d.advance(SETTLE);
  d.click_text("I understand, sign in");
  d.send(Message::Manage(ManageMessage::YtmSignInEnded(Ok(()))));
  assert_eq!(
    account_effects(&mut d),
    [Effect::YtmSignIn, Effect::YtmLikes]
  );
  d.send(Message::Manage(ManageMessage::YtmLikesRead(Ok(Box::new(
    AccountLikes::default(),
  )))));
  d.advance(SETTLE);
  d.snap("connected");
  assert!(shows(&mut d, "No liked songs on YouTube Music yet."));

  // One click, one rating.
  d.click_id("settings-close");
  d.advance(SETTLE);
  d.click_id("bar-like");
  assert_eq!(
    account_effects(&mut d),
    [Effect::YtmRate(video.to_string(), Verb::Like)]
  );

  d.send(Message::Manage(ManageMessage::YtmRated(
    video.to_string(),
    Verb::Like,
    Err(PageError::SignedOut),
  )));
  open_settings(&mut d);
  let search = SettingsMessage::Search("YouTube Account".to_string());
  d.send(Message::Settings(search));
  d.advance(SETTLE);
  d.snap("session-ended");
  assert!(shows(&mut d, "Your YouTube session has ended"));
  d.click_text("Sync now");
  assert_eq!(account_effects(&mut d), [], "disabled until a new sign-in");

  d.click_text("Log out");
  assert_eq!(account_effects(&mut d), [Effect::YtmForget]);
  assert!(!d.app.settings.ytm_account);
  d.advance(SETTLE);
  d.snap("signed-out");
}

#[test]
#[ignore]
fn choose_version() {
  let mut d = Driver::new("choose_version", drive_app());
  let title = d.app.data.favorites[1].title_text().to_string();
  d.click_id("sidebar-settings");
  d.send(Message::Navigate(riff_app::screens::Screen::Liked));
  d.advance(SETTLE);
  d.right_click_text(&title);
  d.click_text("Choose another version");
  assert!(
    d.visible_texts()
      .iter()
      .any(|(text, _)| text == "Automatic")
  );
  d.snap("versions-loading");

  let reply = |d: &mut Driver| {
    let found: Vec<serde_json::Value> = ["aaaaaaaaaaa", "bbbbbbbbbbb"]
      .iter()
      .enumerate()
      .map(|(rank, id)| serde_json::json!({ "id": id, "title": format!("Version {rank}"), "artist": "M83", "duration": 243 }))
      .collect();
    d.send(Message::Ui(UiMessage::Reply(
      riff_app::ui::ReplyTag::Versions {
        token: d.app.ui.versions_token,
      },
      Ok(serde_json::json!({ "success": true, "tracks": found })),
    )));
  };
  reply(&mut d);
  d.snap("versions-found");
  d.click_id("version-1");
  assert!(d.app.ui.modal.is_none());
  assert_eq!(d.app.data.favorites[1].chosen_video(), Some("bbbbbbbbbbb"));

  d.advance(SETTLE);
  d.right_click_text(&title);
  d.click_text("Choose another version");
  reply(&mut d);
  assert!(
    d.visible_texts()
      .iter()
      .any(|(text, _)| text == "M83 • 4:03 • Current choice"),
    "the chosen version is marked"
  );
  d.snap("versions-marked");
  d.escape();
  assert!(d.app.ui.modal.is_none(), "Escape closes the window");
}

/// Titles of "Next up", top to bottom.
fn next_up(d: &Driver) -> Vec<String> {
  let upcoming = d.app.player.up_next();
  upcoming
    .iter()
    .map(|track| track.title_text().to_string())
    .collect()
}

/// Center of the row of the right column that shows `title`.
fn column_row(d: &mut Driver, title: &str) -> Point {
  d.visible_texts()
    .into_iter()
    .rev()
    .find(|(text, _)| text == title)
    .map(|(_, bounds)| bounds.center())
    .unwrap_or_else(|| panic!("no row {title:?}"))
}

fn named_on_screen(d: &mut Driver, id: &str) -> bool {
  d.visible_names().iter().any(|(name, _)| name == id)
}

/// Plays, opens "Next up", drags, goes to the lyrics, closes. Then every state of the column at three window sizes
/// (`RIFF_DRIVE_FULL=1` to read them).
#[test]
#[ignore]
fn side_column() {
  use riff_app::ui::SidePanel;

  let mut d = Driver::new("side_column", drive_app());
  let added = d.app.data.favorites[20].clone();
  let title = added.title_text().to_string();
  d.send(Message::Ui(UiMessage::Track(
    Box::new(added),
    TrackCommand::AddToQueue,
  )));
  d.click_id("bar-queue");
  d.advance(SETTLE);
  assert_eq!(d.app.side_shown(), SidePanel::Next);
  assert_eq!(next_up(&d)[0], title);
  assert!(
    named_on_screen(&mut d, "next-manual-1"),
    "added by hand: marked"
  );
  d.snap("next-up");

  let before = next_up(&d);
  let third = column_row(&mut d, &before[2]);
  let first = column_row(&mut d, &before[0]);
  d.hover(third);
  d.press();
  d.hover(first);
  d.snap("dragging");
  d.release();
  assert_eq!(
    next_up(&d)[..3],
    [before[2].clone(), before[0].clone(), before[1].clone()]
  );

  let first = column_row(&mut d, &before[2]);
  d.hover(first);
  d.snap("hovered-row");
  d.click_id("next-remove-1");
  assert_eq!(next_up(&d)[0], before[0]);

  d.click_id("side-tab-lyrics");
  d.advance(SETTLE);
  assert_eq!(d.app.side_shown(), SidePanel::Lyrics);
  d.snap("lyrics");
  d.click_id("side-close");
  d.advance(SETTLE);
  assert_eq!(d.app.side_shown(), SidePanel::Closed);
  d.snap("closed");

  // A title too long for the column, and one addition by hand.
  d.app.player.queue[2].title =
    Some("A title far too long to hold in the right column of any window".to_string());
  d.send(Message::Ui(UiMessage::Track(
    Box::new(d.app.data.favorites[21].clone()),
    TrackCommand::AddToQueue,
  )));
  for (size, name) in [
    (SIZE, "1920"),
    (Size::new(1280.0, 720.0), "1280"),
    (Size::new(1100.0, 720.0), "1100"),
  ] {
    d.resize(size);
    d.advance(SETTLE);
    d.click_id("bar-queue");
    d.advance(SETTLE);
    assert_eq!(d.app.side_shown(), SidePanel::Next, "{name}");
    let long = d.visible_texts().into_iter().any(|(text, bounds)| {
      text.starts_with("A title far") && bounds.x + bounds.width < size.width
    });
    assert!(long, "{name}: the long title is cut to the column");
    d.snap(&format!("next-up-{name}"));
    d.click_id("side-tab-lyrics");
    d.advance(SETTLE);
    d.snap(&format!("lyrics-{name}"));
    let lyrics = d.app.lyrics.lyrics.take();
    d.advance(SETTLE);
    d.snap(&format!("no-lyrics-{name}"));
    d.app.lyrics.lyrics = lyrics;
    let current = d.app.player.current.take();
    d.advance(SETTLE);
    assert!(!d.app.panel_shown());
    d.snap(&format!("nothing-playing-{name}"));
    d.app.player.current = current;
    d.send(Message::Ui(UiMessage::ExpandPlayer));
    d.advance(SETTLE);
    d.snap(&format!("expanded-{name}"));
    let column = d.app.side_shown();
    d.send(Message::Ui(UiMessage::Side(SidePanel::Next)));
    d.advance(SETTLE);
    assert!(d.app.ui.expanded.open, "{name}: the pane stays");
    assert_eq!(d.app.side_shown(), column, "{name}: the column too");
    d.escape();
    d.advance(SETTLE);
    if d.app.side_shown() != SidePanel::Next {
      d.click_id("bar-queue");
      d.advance(SETTLE);
    }
    assert_eq!(d.app.side_shown(), SidePanel::Next, "{name}");
    d.click_id("bar-queue");
    d.advance(SETTLE);
    assert_eq!(d.app.side_shown(), SidePanel::Closed, "{name}");
  }

  // The narrowest column, in French, then the end of the queue.
  d.app.i18n = Arc::new(I18n::load("fr", Path::new("")));
  d.app.settings.visual.right_panel_width = 240.0;
  d.resize(SIZE);
  d.click_id("bar-queue");
  d.advance(SETTLE);
  d.snap("next-up-narrow-french");
  // In a jam the second line says who added the track, without the mark.
  let mut jam = JamState::new(Role::Host, "Ana");
  jam.entries = (0..d.app.player.queue.len())
    .map(|index| EntryMeta {
      uid: index as u64,
      by: 0,
      by_name: "Ana".to_string(),
    })
    .collect();
  d.app.jam = Some(Box::new(jam));
  d.advance(SETTLE);
  assert!(!named_on_screen(&mut d, "next-manual-1"));
  d.snap("next-up-jam-french");
  d.app.jam = None;
  let upcoming: Vec<usize> = (1..d.app.player.queue.len()).collect();
  d.app.player.remove_from_queue(&upcoming);
  d.advance(SETTLE);
  assert!(d.app.player.up_next().is_empty());
  d.snap("nothing-queued-french");
}

/// Sixty titles heard over the last three weeks, none of them in the queue.
fn heard_log() -> ListenLog {
  let now = riff_core::util::now_millis() as i64;
  let mut log = ListenLog::new(7);
  log.extend((0..180).map(|n| {
    let song = n % 60;
    let listen = Listen {
      song: SongId::new(&format!("ytmusic:heard{song:06}")),
      device: Device {
        id: DeviceId(0),
        kind: DeviceKind::Computer,
      },
      source: Source::Riff,
      start: Moment {
        ms: now - (20 - n as i64 / 60 * 6) * 86_400_000 + n as i64 * 300_000,
        offset_minutes: 60,
      },
      estimated: false,
      lasted: Some(200),
      heard: Some(200),
      idle_start: Some(0),
      idle_end: Some(0),
      muted: false,
      end: Some(End::Ended),
      origin: Origin::List,
      picked: true,
      kept: false,
    };
    let info = SongInfo {
      title: format!("Chosen here {song}"),
      artist: format!("Neighbour band {song}"),
      seconds: Some(200),
    };
    (listen, info)
  }));
  log
}

/// The current title has sounded for a few seconds.
fn sounds(d: &mut Driver) {
  d.send(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(200)),
    sample_rate: 48_000,
  }));
  d.send(Message::Audio(AudioEvent::Position(Duration::from_secs(3))));
  run_engine(d);
}

/// The end of a list, "Next up" filled by the engine, then three of its titles skipped.
#[test]
#[ignore]
fn what_follows() {
  for (size, name) in [(SIZE, "1920"), (Size::new(1280.0, 720.0), "1280")] {
    let mut d = Driver::new(&format!("what_follows-{name}"), drive_app());
    d.app.data.autoplay = true;
    d.send(Message::ListenLogRead(Box::new(Read {
      log: heard_log(),
      dirty: false,
    })));
    let reserve = Reserve::load(&d.dir().join("data").join("neighbours.json"), 0);
    d.send(Message::Neighbours(Reply::Loaded(Box::new(reserve))));
    run_engine(&mut d);
    d.resize(size);
    let last = d.app.player.queue.len() - 1;
    d.send(Message::Ui(UiMessage::RowActivated(ListId::Queue, last)));
    d.click_id("bar-queue");
    d.advance(SETTLE);
    assert!(next_up(&d).is_empty(), "{name}: the last of the list");
    d.snap("end-of-the-list");
    sounds(&mut d);
    d.click_id("bar-next");
    run_engine(&mut d);
    d.advance(SETTLE);
    let filled = next_up(&d);
    assert_eq!(filled.len(), 23, "{name}: {filled:?}");
    assert!(filled.iter().all(|title| title.starts_with("Chosen here")));
    d.snap("filled");

    for _ in 0..3 {
      sounds(&mut d);
      d.click_id("bar-next");
      run_engine(&mut d);
    }
    d.advance(SETTLE);
    let other = next_up(&d);
    assert!(!other.is_empty(), "{name}");
    assert!(d.app.player.radio && d.app.player.radio_seed.is_none());
    d.snap("after-three-skips");
  }
}

#[test]
#[ignore]
fn queue_order() {
  let mut d = Driver::new("queue_order", drive_app());
  d.click_id("bar-queue");
  d.advance(SETTLE);
  let original = next_up(&d);
  d.snap("in-order");

  d.click_id("bar-shuffle");
  let mixed = next_up(&d);
  assert_ne!(mixed, original);
  let first = mixed[0].clone();
  assert!(
    d.visible_texts().iter().any(|(text, _)| *text == first),
    "the first track of the mix is on screen"
  );
  d.snap("shuffled");
  d.click_id("bar-next");
  assert_eq!(
    d.app.player.current.as_ref().map(Track::title_text),
    Some(first.as_str()),
    "the first track shown is the one that plays"
  );

  let added = d.app.data.favorites[20].title_text().to_string();
  d.send(Message::Navigate(riff_app::screens::Screen::Liked));
  d.advance(SETTLE);
  let track = Box::new(d.app.data.favorites[20].clone());
  d.send(Message::Ui(UiMessage::Track(track, TrackCommand::PlayNext)));
  assert_eq!(next_up(&d)[0], added);
  // Closed, the column does not repeat the titles of the page.
  d.click_id("side-close");
  d.advance(SETTLE);
  let playing = d.app.player.current.as_ref().and_then(|t| t.id.clone());
  let row = d.app.data.favorites[1..3]
    .iter()
    .find(|track| track.id != playing)
    .map(|track| track.title_text().to_string())
    .expect("a row that is not playing");
  d.right_click_text(&row);
  d.snap("menu-play-next");
  d.click_text("Add to queue");
  d.click_id("bar-queue");
  d.advance(SETTLE);
  assert_eq!(next_up(&d)[..2], [added.clone(), row.clone()]);
  d.snap("added-by-hand");

  d.click_id("bar-shuffle");
  assert_eq!(
    next_up(&d)[..2],
    [added, row],
    "additions stay next once the shuffle is off"
  );
  d.snap("back-in-order");
}

#[test]
#[ignore]
fn crash_notice() {
  let mut d = Driver::new("crash_notice", drive_app());
  let report = std::path::PathBuf::from("crash-20260101-000000-000.txt");
  let notice = ManageMessage::CrashReportFound(report.clone());
  d.send(Message::Manage(notice.clone()));
  d.advance(SETTLE);
  d.snap("notice");
  d.take_effects();
  d.click_text("Open report");
  assert!(
    d.take_effects()
      .contains(&Effect::OpenCrashReport(Some(report)))
  );
  assert!(d.app.dialog.is_none());

  d.send(Message::Manage(notice));
  d.click_text("Close");
  assert!(d.app.dialog.is_none(), "Close dismisses the notice");

  open_settings(&mut d);
  d.click_text("About");
  d.advance(SETTLE);
  assert!(
    !shows(&mut d, "Open last crash report"),
    "no report, no button"
  );
  d.app.ui.manage.storage.crash_report = true;
  d.advance(SETTLE);
  d.snap("about-with-report");
  d.take_effects();
  d.click_text("Open last crash report");
  assert!(d.take_effects().contains(&Effect::OpenCrashReport(None)));
}

#[test]
#[ignore]
fn backups() {
  use riff_app::backups::Restored;
  use riff_core::backup::{Entry, Reason};

  let now = jiff::ZonedDateTime::now().datetime();
  let copy = |at: jiff::civil::DateTime, reason, likes| Entry {
    name: format!("copy-{likes}"),
    at,
    reason: Some(reason),
    likes,
    playlists: 12,
    restorable: true,
  };
  let copies = vec![
    copy(now, Reason::Import, 568),
    copy(now.yesterday().unwrap(), Reason::Daily, 540),
    copy(
      jiff::civil::date(2026, 3, 1).at(8, 5, 0, 0),
      Reason::Upgrade,
      1,
    ),
  ];
  let mut d = Driver::new("backups", drive_app());
  open_settings(&mut d);
  d.take_effects();
  d.click("Storage");
  assert!(d.take_effects().contains(&Effect::ListBackups));
  d.send(Message::Manage(ManageMessage::BackupsListed(Vec::new())));
  d.leave();
  d.snap("no-backup");
  assert!(shows(&mut d, "No backup yet"));

  d.send(Message::Manage(ManageMessage::BackupsListed(copies)));
  d.snap("storage-page");
  assert!(shows(
    &mut d,
    "568 liked songs, 12 playlists · Before an import"
  ));
  assert!(shows(
    &mut d,
    "1 liked song, 12 playlists · Before an update"
  ));
  assert!(shows(&mut d, "2026-03-01, 08:05"));
  d.take_effects();
  d.click_text_nth("Restore", 1);
  assert!(d.app.dialog.is_some(), "a restore is confirmed first");
  d.advance(SETTLE);
  d.snap("confirm");
  d.click_text("Restore");
  let jobs: Vec<String> = d
    .take_effects()
    .into_iter()
    .filter_map(|effect| match effect {
      Effect::RestoreBackup(job) => Some(job.name.clone()),
      _ => None,
    })
    .collect();
  assert_eq!(jobs, ["copy-540"]);
  assert!(d.app.ui.manage.backups.restoring);

  let mut data = d.app.data.clone();
  data.favorites.truncate(5);
  d.send(Message::Manage(ManageMessage::BackupRestored(Ok(
    Box::new(Restored {
      data,
      settings: None,
      stats: None,
      months: None,
      log: None,
      archive: None,
      taste: None,
    }),
  ))));
  d.advance(SETTLE);
  d.snap("restored");
  assert_eq!(d.app.data.favorites.len(), 5);
  assert!(!d.app.ui.manage.backups.restoring);

  d.app.i18n = std::sync::Arc::new(riff_app::i18n::I18n::load("fr", Path::new("no-cache")));
  d.advance(SETTLE);
  d.snap("french");
  assert!(shows(&mut d, "Sauvegardes"));
}

/// `drive_app` with a month of listens: 14 tracks, the first heard the most, one with very long names.
fn listened_app() -> riff_app::app::App {
  let mut app = drive_app();
  let now = MonthKey::now().expect("clock between 2000 and 2100");
  let mut tracks: Vec<Track> = app.data.favorites.iter().take(14).cloned().collect();
  tracks[1].title =
    Some("A very long title that goes on and on until it cannot fit anywhere".into());
  tracks[1].artist = Some("The Orchestra With The Longest Name Anyone Ever Registered".into());
  tracks[1].id = Some("long".to_string());
  for (rank, track) in tracks.iter().enumerate() {
    for _ in rank..tracks.len() + 2 {
      app.months.record_play(track, "ytmusic", 190.0, now);
      app.stats.record_play(track, "ytmusic", 1);
    }
  }
  app
}

#[test]
#[ignore]
fn listening_page() {
  let mut d = Driver::new("listening_page", listened_app());
  d.send(Message::Navigate(Screen::History));
  d.snap("history");

  d.click_text("Your listening");
  assert_eq!(d.app.screen, Screen::Listening);
  assert_eq!(d.app.ui.listening.period, Period::ThisMonth);
  assert_eq!(d.app.ui.listening.tracks.len(), 10);
  d.hover(NEUTRAL);
  d.snap_crop("this-month-1080", Rectangle::with_size(SIZE));

  d.click_text("Last month");
  assert_eq!(d.app.ui.listening.period, Period::LastMonth);
  assert!(d.app.ui.listening.tracks.is_empty());
  d.snap("last-month-empty");

  d.click_text("All time");
  assert_eq!(d.app.ui.listening.period, Period::AllTime);
  assert!(
    d.visible_texts()
      .iter()
      .any(|(text, _)| text.starts_with("About "))
  );
  d.snap("all-time");

  d.click_text("This month");
  let (artist, _) = d.app.ui.listening.artists[0].clone();
  // The rows of the tracks link the same name: the artist list comes after them.
  let shown = d
    .visible_texts()
    .iter()
    .filter(|(text, _)| *text == artist)
    .count();
  d.click_text_nth(&artist, shown - 1);
  assert_eq!(d.app.screen, Screen::Artist);
  assert_eq!(d.app.ui.artist.name, artist);
  d.escape();
  assert_eq!(d.app.screen, Screen::Listening);

  d.click_text("Clear");
  assert!(d.app.dialog.is_some());
  d.snap("confirm-clear");
  d.click_text("Cancel");
  assert!(d.app.dialog.is_none() && !d.app.months.is_empty());

  let small = Size::new(1280.0, 720.0);
  d.resize(small);
  d.hover(Point::new(640.0, 360.0));
  d.snap_crop("this-month-720", Rectangle::with_size(small));

  d.resize(SIZE);
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.click_text("Depuis le début");
  d.hover(NEUTRAL);
  d.snap("all-time-fr");
  d.resize(small);
  d.snap_crop("all-time-fr-720", Rectangle::with_size(small));
  d.resize(SIZE);

  d.click_id("listening-back");
  assert_eq!(d.app.screen, Screen::History);
}

/// Reply of `/api/tools-status` with the two states, on the system running the bench.
fn tools_reply(yt_dlp: &str, ffmpeg: &str, install: &str, percent: u32) -> Message {
  Message::Ui(UiMessage::Reply(
    riff_app::ui::ReplyTag::Manage(riff_app::manage::ManageReply::ToolsStatus),
    Ok(serde_json::json!({
      "ytdlp": yt_dlp == "installed",
      "ffmpeg": ffmpeg == "installed",
      "ffmpegOptional": cfg!(target_os = "macos"),
      "states": { "yt-dlp": yt_dlp, "ffmpeg": ffmpeg },
      "progress": { "status": install, "tool": "yt-dlp", "percent": percent, "error": "" }
    })),
  ))
}

#[test]
#[ignore]
fn first_launch_tools() {
  use riff_app::download_ui::DownloadMessage;
  let app = riff_app::app::App::new(
    riff_app::window::PersistedWindowState::default(),
    riff_app::settings::NativeSettings::default(),
    I18n::default(),
  );
  let mut d = Driver::new("first_launch_tools", app);
  d.send(tools_reply("missing", "missing", "idle", 0));
  assert_eq!(d.app.ui.modal, None, "nothing is asked at first launch");
  d.snap("start");

  let track = Track {
    id: Some("abc".to_string()),
    title: Some("Midnight City".to_string()),
    artist: Some("M83".to_string()),
    url: Some("https://www.youtube.com/watch?v=abc".to_string()),
    duration: Some(243.0),
    ..Track::default()
  };
  d.send(Message::Download(DownloadMessage::Open(Box::new(track))));
  d.send(Message::Download(DownloadMessage::Start));
  d.send(tools_reply("missing", "missing", "idle", 0));
  d.hover(NEUTRAL);
  d.snap("download");
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.snap("download-fr");
  d.app.i18n = I18n::default().into();

  d.take_effects();
  d.click_text("Install");
  assert!(d.app.ui.manage.tools.installing);
  d.send(tools_reply("missing", "missing", "downloading", 40));
  d.hover(NEUTRAL);
  d.snap("installing");
  d.click_text("Close");
  assert!(d.app.ui.manage.tools.ask.is_none());

  d.send(tools_reply("gone", "missing", "done", 0));
  d.send(Message::Download(DownloadMessage::Start));
  d.send(tools_reply("gone", "missing", "done", 0));
  d.hover(NEUTRAL);
  d.snap("gone");
  d.take_effects();
  d.click_text("Open folder");
  assert!(d.take_effects().contains(&Effect::OpenToolsFolder));
  d.click_text("Install");
  d.send(tools_reply("installed", "installed", "done", 100));
  assert_eq!(d.app.ui.modal, Some(riff_app::ui::Modal::Download));
  assert!(
    d.take_effects()
      .iter()
      .any(|effect| matches!(effect, Effect::RunDownload(_))),
    "the download goes on by itself"
  );

  d.escape();
  open_settings(&mut d);
  d.click_text("Storage");
  d.send(tools_reply("broken", "installed", "idle", 0));
  d.hover(NEUTRAL);
  d.snap("settings-storage");
}

/// `drive_app` with a saved album, local files and history.
fn library_app() -> riff_app::app::App {
  let mut app = drive_app();
  app.data.saved_albums = vec![saved_album()];
  app.data.local_files = app.data.favorites[..8].to_vec();
  for track in &mut app.data.local_files {
    track.album = Some("Home recordings".to_string());
    track.platform = Some("local".to_string());
  }
  app
}

fn saved_album() -> SavedAlbum {
  SavedAlbum {
    id: Some("alb-1".to_string()),
    title: Some("Discovery".to_string()),
    artist: Some("Daft Punk".to_string()),
    year: Some("2013".to_string()),
    ..SavedAlbum::default()
  }
}

fn menu_labels(d: &Driver) -> Vec<String> {
  let menu = d.app.menu.as_ref().expect("an open menu");
  menu.items.iter().map(|item| item.label.clone()).collect()
}

#[test]
#[ignore]
fn list_actions() {
  let mut d = Driver::new("list_actions", library_app());
  let small = Size::new(1280.0, 720.0);
  let both = |d: &mut Driver, page: &str| {
    d.advance(SETTLE);
    d.leave();
    d.snap_crop(page, Rectangle::with_size(SIZE));
    d.resize(small);
    d.advance(SETTLE);
    let names = d.visible_names();
    let more = names.iter().find(|(name, _)| name == "list-more");
    let (_, more) = more.expect("the \"...\" button at 1280 x 720");
    assert!(
      more.x + more.width <= small.width && more.y + more.height <= small.height,
      "{page}: {more:?}"
    );
    d.snap_crop(&format!("{page}-720"), Rectangle::with_size(small));
    d.resize(SIZE);
    d.advance(SETTLE);
  };

  // The sidebar row of a saved album: right click, then "Play next" waits for the tracks.
  d.click_text("Albums");
  d.advance(SETTLE);
  d.right_click_text("Discovery");
  d.advance(SETTLE);
  d.snap_crop("menu-sidebar-album", Rectangle::with_size(SIZE));
  assert!(menu_labels(&d).contains(&"Remove album".to_string()));
  d.take_effects();
  d.click_text("Play next");
  assert!(
    d.take_effects()
      .iter()
      .any(|effect| matches!(effect, Effect::CoreJson { path, .. } if *path == "/api/ytm/album"))
  );

  d.send(Message::Ui(UiMessage::OpenAlbum(Box::new(saved_album()))));
  d.advance(SETTLE);
  d.snap("album-loading");
  let run = d.app.ui.album.run;
  let tracks: Vec<serde_json::Value> = (1..=13)
    .map(|rank| {
      serde_json::json!({
        "id": format!("ram-{rank}"),
        "title": format!("Memory {rank}"),
        "url": format!("https://exemple.invalid/ram-{rank}"),
        "duration": 200,
      })
    })
    .collect();
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::AlbumTracks { run },
    Ok(serde_json::json!({ "success": true, "tracks": tracks })),
  )));
  d.advance(SETTLE);
  d.click_text("Play");
  assert_eq!(d.app.player.queue.len(), 13);
  assert_eq!(d.app.player.scope.as_deref(), Some("album:alb-1"));
  d.click_text("Shuffle");
  assert!(d.app.player.shuffle && d.app.data.shuffle_lists.is_empty());

  // "..." opens at the pointer.
  let more = d.center("list-more");
  d.click_id("list-more");
  let menu = d.app.menu.as_ref().expect("the menu of the album");
  assert!((menu.position.x - more.x).abs() < 1.0 && (menu.position.y - more.y).abs() < 1.0);
  d.advance(SETTLE);
  d.snap_crop("menu", Rectangle::with_size(SIZE));
  d.escape();
  assert!(d.app.menu.is_none());

  both(&mut d, "album");

  let artist = d.app.data.favorites[0].artist_text();
  d.send(Message::Ui(UiMessage::OpenArtist(artist.clone())));
  d.advance(SETTLE);
  d.snap("artist-loading");
  d.app.ui.artist.tracks = d.app.data.favorites[..8].to_vec();
  d.app.ui.artist.loading = false;
  d.app.ui.artist.bio = "A band.".to_string();
  both(&mut d, "artist");
  d.click_id("list-more");
  assert!(menu_labels(&d).contains(&"Block artist".to_string()));
  d.click_text("Block artist");
  assert!(d.app.data.is_artist_blocked(&artist));
  d.click_id("list-more");
  assert!(menu_labels(&d).contains(&"Unblock artist".to_string()));
  d.click_text("Unblock artist");
  assert!(!d.app.data.is_artist_blocked(&artist));

  for (page, screen, scope) in [
    ("liked", Screen::Liked, "favorites"),
    ("local", Screen::Library, "local"),
    ("history", Screen::History, "history"),
  ] {
    d.send(Message::Navigate(screen));
    d.advance(SETTLE);
    d.click_text("Play");
    assert_eq!(d.app.player.scope.as_deref(), Some(scope), "{page}");
    both(&mut d, page);
  }

  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  d.advance(SETTLE);
  d.click_text("Shuffle");
  assert!(d.app.data.shuffle_on("pl:pl-1"));
  d.click_text("Play");
  assert!(!d.app.data.shuffle_on("pl:pl-1"));
  both(&mut d, "playlist");

  // Cards: home tile, playlists page, saved albums page, local albums.
  d.send(Message::Navigate(Screen::Home));
  d.advance(SETTLE);
  d.right_click_text("Liked songs");
  assert!(menu_labels(&d).contains(&"Export as JSON".to_string()));
  d.advance(SETTLE);
  d.snap("menu-home-tile");
  d.escape();
  d.click_text("Playlists");
  d.advance(SETTLE);
  d.right_click_text("Concentration");
  assert!(menu_labels(&d).contains(&"Download all".to_string()));
  d.escape();
  for (screen, card) in [
    (Screen::Playlists, "Night road"),
    (Screen::Albums, "Discovery"),
    (Screen::Library, "Home recordings"),
  ] {
    d.send(Message::Navigate(screen));
    d.advance(SETTLE);
    d.right_click_text(card);
    assert!(
      menu_labels(&d).contains(&"Start radio".to_string()),
      "{card}"
    );
    d.escape();
  }

  // French labels, the longest ones.
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.send(Message::Ui(UiMessage::OpenAlbum(Box::new(saved_album()))));
  let run = d.app.ui.album.run;
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::AlbumTracks { run },
    Ok(serde_json::json!({ "success": true, "tracks": tracks })),
  )));
  both(&mut d, "album-fr");
  d.send(Message::Ui(UiMessage::OpenArtist(artist)));
  d.app.ui.artist.tracks = d.app.data.favorites[..8].to_vec();
  d.app.ui.artist.loading = false;
  d.app.ui.artist.bio = "A band.".to_string();
  both(&mut d, "artist-fr");
  d.send(Message::Navigate(Screen::Liked));
  both(&mut d, "liked-fr");
  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  both(&mut d, "playlist-fr");
  d.send(Message::Navigate(Screen::Library));
  both(&mut d, "local-fr");
  d.send(Message::Navigate(Screen::History));
  both(&mut d, "history-fr");
  d.click_id("list-more");
  d.advance(SETTLE);
  d.snap_crop("menu-fr", Rectangle::with_size(SIZE));
}

/// A playlist shared by a link, from its menu to the copy saved by whoever opens it.
#[test]
#[ignore]
fn shared_playlist() {
  let mut app = drive_app();
  let tracks = &mut app.data.playlists[0].tracks;
  for (rank, track) in tracks.iter_mut().enumerate() {
    track.id = Some(format!("video-{rank:05}"));
  }
  tracks[3].platform = Some("local".to_string());
  let replied: Vec<serde_json::Value> = tracks
    .iter()
    .filter(|track| !track.is_local())
    .skip(2)
    .map(|track| {
      let mut song = serde_json::to_value(track).expect("track");
      song["platform"] = "youtube".into();
      song
    })
    .collect();
  let mut d = Driver::new("shared_playlist", app);
  let sizes = [SIZE, Size::new(1280.0, 720.0)];
  let both = |d: &mut Driver, page: &str| {
    for size in sizes {
      d.resize(size);
      d.advance(SETTLE);
      d.leave();
      d.snap_crop(
        &format!("{page}-{}", size.height),
        Rectangle::with_size(size),
      );
    }
    d.resize(SIZE);
    d.advance(SETTLE);
  };
  let toasts = |effects: &[Effect]| -> Vec<String> {
    effects
      .iter()
      .filter_map(|effect| match effect {
        Effect::Toast(text, _) => Some(text.clone()),
        _ => None,
      })
      .collect()
  };

  for (lang, size) in [("en", sizes[0]), ("fr", sizes[1])] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    d.resize(size);
    d.send(Message::Navigate(Screen::Playlists));
    d.advance(SETTLE);
    d.right_click_text("Night road");
    d.advance(SETTLE);
    d.snap_crop(&format!("menu-{lang}"), Rectangle::with_size(size));
    let copy = d.app.i18n.t("Copy link");
    assert!(menu_labels(&d).contains(&copy));
    d.escape();
  }
  d.app.i18n = I18n::load("en", Path::new("absent")).into();
  d.resize(SIZE);

  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  d.advance(SETTLE);
  d.click_id("list-more");
  d.take_effects();
  d.click_text("Copy link");
  let effects = d.take_effects();
  let link = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::CopyText(link) => Some(link.clone()),
      _ => None,
    })
    .expect("a link on the clipboard");
  assert_eq!(
    toasts(&effects),
    ["Link copied, without 1 track that is not on YouTube"]
  );

  // Pasted in the search field, it opens the page.
  d.send(Message::Ui(UiMessage::SearchInput(link)));
  d.advance(SETTLE);
  assert_eq!(d.app.screen, Screen::Album);
  let run = d.app.ui.album.run;
  both(&mut d, "loading");
  d.take_effects();
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::SharedTracks { run },
    Ok(serde_json::json!({ "success": true, "tracks": replied, "complete": false })),
  )));
  assert_eq!(toasts(&d.take_effects()), ["2 tracks could not be loaded"]);
  assert_eq!(d.app.data.playlists.len(), 2);
  assert!(d.app.data.saved_albums.is_empty());
  both(&mut d, "page");
  // A link names no author.
  assert!(!shows(&mut d, "Unknown artist"));
  d.click_id("list-more");
  assert!(menu_labels(&d).contains(&"Save playlist".to_string()));
  d.advance(SETTLE);
  d.snap_crop("page-menu", Rectangle::with_size(SIZE));
  d.escape();

  d.click_id("album-save");
  assert_eq!(toasts(&d.take_effects()), ["Playlist saved"]);
  assert_eq!(d.app.data.playlists.len(), 3);
  assert_eq!(d.app.screen, Screen::PlaylistDetail);
  both(&mut d, "saved");

  // In French, and a list that does not load.
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  let link = "https://pouskit.github.io/riff-rs/playlist/#1.Um9hZA.dQw4w9WgXcQ";
  d.send(Message::Ui(UiMessage::SearchInput(link.to_string())));
  let run = d.app.ui.album.run;
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::SharedTracks { run },
    Err("offline".to_string()),
  )));
  both(&mut d, "failed-fr");
}

/// The reply `/api/ytm/search` gives for a recorded response of YouTube Music.
fn recorded(response: &str) -> serde_json::Value {
  let doc = serde_json::from_str(response).expect("fixture");
  let page = riff_core::services::ytm_items::parse_search(&doc);
  serde_json::json!({
    "success": true,
    "top": page.top.map(|top| top.to_json()),
    "items": page.items.iter().map(|item| item.to_json()).collect::<Vec<_>>(),
    "continuation": page.continuation,
  })
}

fn search_reply(d: &mut Driver, filter: SearchFilter, value: serde_json::Value) {
  let token = d.app.ui.search.token;
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::Search { token, filter },
    Ok(value),
  )));
  d.advance(SETTLE);
}

fn search_for(d: &mut Driver, query: &str) {
  d.send(Message::Ui(UiMessage::SearchInput(query.to_string())));
  d.send(Message::Ui(UiMessage::SearchSubmit));
  d.send(Message::Ui(UiMessage::PressedElsewhere));
  d.take_effects();
}

fn asked(d: &mut Driver, filter: &str) -> bool {
  let pair = ("filter".to_string(), filter.to_string());
  d.take_effects().iter().any(
    |effect| matches!(effect, Effect::CoreJson { path: "/api/ytm/search", query, .. } if query.contains(&pair)),
  )
}

#[test]
#[ignore]
fn search_results() {
  use riff_app::theme::tokens::search_results as metrics;
  macro_rules! fixture {
    ($name:literal) => {
      include_str!(concat!(
        "../../riff-core/tests/fixtures/ytm_search_",
        $name,
        ".json"
      ))
    };
  }
  let all = recorded(fixture!("all-artist"));
  let of_kind = |kind: &str| {
    let mut page = all.clone();
    let items: Vec<_> = page["items"]
      .as_array()
      .expect("items")
      .iter()
      .filter(|item| item["kind"] == kind)
      .cloned()
      .collect();
    page["top"] = serde_json::Value::Null;
    page["items"] = items.into();
    page
  };
  let mut d = Driver::new("search_results", drive_app());
  let small = Size::new(1280.0, 720.0);
  let tall = Size::new(1920.0, 2300.0);
  let both = |d: &mut Driver, name: &str| {
    d.leave();
    d.advance(SETTLE);
    d.snap_crop(name, Rectangle::with_size(SIZE));
    d.resize(small);
    d.advance(SETTLE);
    d.snap_crop(&format!("{name}-720"), Rectangle::with_size(small));
    d.resize(SIZE);
    d.advance(SETTLE);
  };

  for lang in ["en", "fr"] {
    d.app.i18n = std::sync::Arc::new(I18n::load(lang, Path::new("/nonexistent")));
    search_for(&mut d, "daft punk");
    d.send(Message::Ui(UiMessage::SetSearchFilter(SearchFilter::All)));
    d.advance(SETTLE);
    d.snap(&format!("{lang}-loading"));
    search_reply(&mut d, SearchFilter::All, all.clone());
    both(&mut d, &format!("{lang}-all"));
    let video = if lang == "fr" { "Vidéo" } else { "Video" };
    assert!(
      shows(&mut d, &format!("{video} \u{2022} ")),
      "a video says so"
    );

    // A page tall enough for every row: its end asks for the songs by itself.
    d.take_effects();
    d.resize(tall);
    d.advance(SETTLE);
    d.snap_crop(&format!("{lang}-all-whole"), Rectangle::with_size(tall));
    assert!(asked(&mut d, "songs"), "the sensor at the end of the page");
    let token = d.app.ui.search.token;
    let more = |value| {
      Message::Ui(UiMessage::Reply(
        ReplyTag::SearchMore {
          token,
          filter: SearchFilter::All,
        },
        value,
      ))
    };
    d.send(more(Err("cut off".to_string())));
    d.advance(SETTLE);
    d.snap_crop(&format!("{lang}-all-retry"), Rectangle::with_size(tall));
    d.click_text(if lang == "fr" { "Réessayer" } else { "Retry" });
    assert!(asked(&mut d, "songs"));
    d.send(more(Ok(recorded(fixture!("songs1")))));
    d.advance(SETTLE);
    // The scroll position of the virtual list counts from `list_top`: check it against what is drawn.
    let y = |d: &mut Driver, wanted: &str| {
      let texts = d.visible_texts();
      let found = texts.iter().find(|(text, _)| text == wanted);
      found.unwrap_or_else(|| panic!("{wanted} on screen")).1.y
    };
    let drawn = y(&mut d, "Digital Love") - y(&mut d, "Veridis Quo");
    let under_card = riff_app::theme::tokens::home::MAIN_TOP
      + metrics::CHIP_HEIGHT
      + metrics::CHIPS_MARGIN
      + metrics::TITLE_HEIGHT
      + metrics::TOP_HEIGHT
      + metrics::SECTION_MARGIN
      + metrics::TITLE_HEIGHT
      + 4.0 * riff_app::ui::ROW_HEIGHT;
    let counted = riff_app::screens::search::list_top(&d.app) - under_card;
    assert!((drawn - counted).abs() < 1.5, "{drawn} != {counted}");
    d.snap_crop(&format!("{lang}-all-more"), Rectangle::with_size(tall));
    d.resize(SIZE);
    d.advance(SETTLE);

    for (filter, label, value) in [
      (
        SearchFilter::Videos,
        ["Videos", "Vidéos"],
        recorded(fixture!("videos")),
      ),
      (
        SearchFilter::Albums,
        ["Albums", "Albums"],
        recorded(fixture!("albums")),
      ),
      (
        SearchFilter::Artists,
        ["Artists", "Artistes"],
        of_kind("artist"),
      ),
      (
        SearchFilter::Playlists,
        ["Playlists", "Playlists"],
        of_kind("playlist"),
      ),
      (
        SearchFilter::Songs,
        ["Songs", "Titres"],
        recorded(fixture!("songs1")),
      ),
    ] {
      // The chip is the last widget with that label: the sidebar has its own "Albums" and "Playlists".
      d.send(Message::Ui(UiMessage::SetSearchFilter(filter)));
      assert!(asked(&mut d, filter.query()));
      search_reply(&mut d, filter, value);
      assert!(
        d.visible_texts()
          .iter()
          .any(|(text, _)| text == label[usize::from(lang == "fr")]),
        "{filter:?}"
      );
      both(&mut d, &format!("{lang}-{}", filter.query()));
    }

    search_for(&mut d, "get lucky daft punk");
    d.send(Message::Ui(UiMessage::SetSearchFilter(SearchFilter::All)));
    search_reply(&mut d, SearchFilter::All, recorded(fixture!("all-song")));
    both(&mut d, &format!("{lang}-song"));

    search_for(&mut d, "zzzz");
    search_reply(
      &mut d,
      SearchFilter::All,
      serde_json::json!({ "success": true, "top": null, "items": [], "continuation": null }),
    );
    d.snap(&format!("{lang}-none"));
    search_for(&mut d, "offline");
    search_reply(
      &mut d,
      SearchFilter::All,
      serde_json::json!({ "success": false, "error": "Offline: no internet connection", "offline": true }),
    );
    d.advance(SETTLE);
    d.snap(&format!("{lang}-error"));
    d.click_text(if lang == "fr" { "Réessayer" } else { "Retry" });
    assert!(asked(&mut d, "all"));
  }

  // The card: its Play button starts the first song of the artist, itself opens the artist.
  d.app.i18n = std::sync::Arc::new(I18n::default());
  search_for(&mut d, "daft punk");
  search_reply(&mut d, SearchFilter::All, all.clone());
  d.click_id("search-top-play");
  let playing = d.app.player.current.as_ref().and_then(|t| t.id.clone());
  assert_eq!(playing.as_deref(), Some("khnokW3Mw24"));
  assert_eq!(d.app.screen, Screen::Search);
  // The card rows are under the fold.
  d.resize(tall);
  d.advance(SETTLE);
  d.right_click_text("Discovery");
  d.click_text("Save album");
  assert_eq!(
    d.app.data.saved_albums[0].id.as_deref(),
    Some("MPREb_7ltM34kr0mH")
  );
  d.advance(SETTLE);
  d.click_text("Discovery");
  assert_eq!(d.app.screen, Screen::Album);
  assert_eq!(
    d.app.ui.album.album.id.as_deref(),
    Some("MPREb_7ltM34kr0mH")
  );
  d.resize(SIZE);
  d.send(Message::Navigate(Screen::Search));
  d.advance(SETTLE);
  let card = d.bounds("search-top");
  d.hover(Point::new(card.x + card.width - 8.0, card.y + 8.0));
  d.advance(SETTLE);
  d.snap("card-hover");
  d.click_id("search-top");
  assert_eq!(d.app.screen, Screen::Artist);
}

/// Walks the screens in French: no text may still be an English key that French translates otherwise.
/// The other texts left in `steps.txt` are read by hand, to spot the English written outside the keys.
struct French {
  driver: Driver,
  dictionary: I18n,
  english: BTreeSet<String>,
}

impl French {
  /// Checks the whole page, on a window tall enough to show it.
  fn check(&mut self, step: &str) {
    let d = &mut self.driver;
    d.resize(Size::new(SIZE.width, 3000.0));
    d.advance(SETTLE);
    d.leave();
    d.snap(step);
    for (text, _) in d.visible_texts() {
      if UI_KEYS.contains(&text.as_str()) && self.dictionary.t(&text) != text {
        self.english.insert(format!("{step}: {text}"));
      }
    }
    d.resize(SIZE);
    d.advance(SETTLE);
  }

  /// Full resolution captures at both sizes, for the layout.
  fn capture(&mut self, name: &str) {
    let d = &mut self.driver;
    d.leave();
    for (size, suffix) in [(SIZE, "1080"), (Size::new(1280.0, 720.0), "720")] {
      d.resize(size);
      d.advance(SETTLE);
      d.snap_crop(&format!("{name}-{suffix}"), Rectangle::with_size(size));
    }
    d.resize(SIZE);
    d.advance(SETTLE);
  }

  fn send(&mut self, message: Message) {
    self.driver.send(message);
    self.driver.advance(SETTLE);
  }

  fn ui(&mut self, message: UiMessage) {
    self.send(Message::Ui(message));
  }

  fn go(&mut self, screen: Screen) {
    self.send(Message::Navigate(screen));
  }
}

fn french_app() -> riff_app::app::App {
  let mut app = listened_app();
  let library = library_app();
  app.data.saved_albums = library.data.saved_albums;
  app.data.local_files = library.data.local_files;
  app.data.song_mixes = Some(six_seeds());
  app.i18n = std::sync::Arc::new(I18n::load("fr", Path::new("absent")));
  app
}

#[test]
#[ignore]
fn french() {
  let mut f = French {
    driver: Driver::new("french", french_app()),
    dictionary: I18n::load("fr", Path::new("absent")),
    english: BTreeSet::new(),
  };

  f.capture("home");
  f.check("home");

  f.go(Screen::Search);
  f.check("search-start");
  let page = recorded(include_str!(
    "../../riff-core/tests/fixtures/ytm_search_all-artist.json"
  ));
  search_for(&mut f.driver, "daft punk");
  search_reply(&mut f.driver, SearchFilter::All, page.clone());
  f.capture("search");
  f.check("search-results");
  for filter in [
    SearchFilter::Songs,
    SearchFilter::Videos,
    SearchFilter::Albums,
    SearchFilter::Artists,
    SearchFilter::Playlists,
  ] {
    f.ui(UiMessage::SetSearchFilter(filter));
    search_reply(&mut f.driver, filter, page.clone());
    f.check(&format!("search-{filter:?}"));
  }
  f.ui(UiMessage::SetSearchFilter(SearchFilter::All));
  search_for(&mut f.driver, "zzzz");
  search_reply(
    &mut f.driver,
    SearchFilter::All,
    serde_json::json!({ "success": true, "top": null, "items": [] }),
  );
  f.check("search-empty");
  search_for(&mut f.driver, "offline");
  let token = f.driver.app.ui.search.token;
  f.ui(UiMessage::Reply(
    ReplyTag::Search {
      token,
      filter: SearchFilter::All,
    },
    Err("cut off".to_string()),
  ));
  f.check("search-error");

  for screen in [
    Screen::Liked,
    Screen::Albums,
    Screen::Library,
    Screen::History,
    Screen::Listening,
    Screen::Playlists,
  ] {
    f.go(screen);
    f.check(&format!("{screen:?}"));
  }

  f.ui(UiMessage::OpenPlaylist("pl-1".to_string()));
  f.check("playlist");
  f.driver.right_click_text("Midnight City 2");
  f.driver.advance(SETTLE);
  f.check("menu-track");
  f.driver.escape();

  f.ui(UiMessage::OpenAlbum(Box::new(saved_album())));
  let run = f.driver.app.ui.album.run;
  let tracks: Vec<serde_json::Value> = (1..=13)
    .map(
      |rank| serde_json::json!({ "id": format!("ram-{rank}"), "title": format!("Memory {rank}") }),
    )
    .collect();
  f.ui(UiMessage::Reply(
    ReplyTag::AlbumTracks { run },
    Ok(serde_json::json!({ "success": true, "tracks": tracks })),
  ));
  f.capture("album");
  f.check("album");

  f.ui(UiMessage::OpenArtist("Muse".to_string()));
  let run = f.driver.app.ui.artist.run;
  let songs: Vec<serde_json::Value> = (1..=6)
    .map(
      |rank| serde_json::json!({ "id": format!("muse-{rank}"), "title": format!("Song {rank}") }),
    )
    .collect();
  f.ui(UiMessage::Reply(
    ReplyTag::Artist { run },
    Ok(serde_json::json!({ "success": true, "artist": {
      "name": "Muse", "isVerified": true, "fans": 75_800_000, "bio": "Bio", "tracks": songs,
      "albums": [{ "title": "Absolution", "artist": "Muse", "trackCount": 14 }]
    } })),
  ));
  f.check("artist");

  // The playback panel, then the side panels of the bar.
  f.go(Screen::Home);
  f.driver.click_text("Midnight City 1");
  f.driver.advance(SETTLE);
  f.capture("player");
  f.check("player");
  f.driver.escape();
  f.driver.advance(SETTLE);
  for (button, close) in [("bar-queue", "side-close"), ("bar-lyrics", "side-close")] {
    f.driver.click_id(button);
    f.driver.advance(SETTLE);
    f.check(button);
    f.driver.click_id(close);
    f.driver.advance(SETTLE);
  }
  f.send(Message::Jam(JamMessage::TogglePanel));
  f.driver.advance(SETTLE);
  f.check("jam");
  f.driver.click_id("side-close");
  f.driver.advance(SETTLE);
  f.send(Message::Lyrics(LyricsMessage::OpenEditor));
  f.check("lyrics-editor");
  f.driver.escape();
  f.send(Message::Lyrics(LyricsMessage::OpenSync));
  f.check("lyrics-sync");
  f.send(Message::Lyrics(LyricsMessage::SyncClose));
  f.send(Message::Lyrics(LyricsMessage::OpenTvk));
  f.check("karaoke");
  f.send(Message::Lyrics(LyricsMessage::Tvk(TvkMessage::SetPanel(
    true,
  ))));
  f.check("karaoke-panel");
  f.driver.escape();
  f.driver.escape();

  f.go(Screen::Settings);
  f.capture("settings");
  for category in Category::ALL {
    f.send(Message::Settings(SettingsMessage::OpenCategory(category)));
    f.check(&format!("settings-{}", category.key()));
    if category == Category::Advanced {
      f.send(Message::Settings(SettingsMessage::ToggleAdvanced));
      f.check("settings-advanced-open");
    }
    if category == Category::Appearance {
      f.send(Message::Settings(SettingsMessage::WallpaperSyncTogglePanel));
      // A program that covers the desktop is named above the options.
      f.send(Message::Settings(SettingsMessage::WallpaperCover(Some(
        "wallpaper64".to_string(),
      ))));
      f.driver.advance(SETTLE);
      assert!(
        f.driver
          .visible_texts()
          .iter()
          .any(|(text, _)| text.contains("wallpaper64")),
        "the notice is shown"
      );
      f.check("settings-theme-panels");
    }
    for (page, panel) in [
      (Category::Integrations, Panel::Import),
      (Category::Advanced, Panel::JamServers),
    ] {
      if category == page {
        f.send(Message::Settings(SettingsMessage::Unfold(panel)));
        f.check(&format!("settings-{}-unfolded", page.key()));
      }
    }
  }

  f.go(Screen::Home);
  f.send(Message::AudioPrefs(AudioMessage::Open));
  f.check("audio-window");
  f.driver.click_id("sound-close");
  // The window scrolls its tabs; the expanded player shows them whole in the tall window of `check`.
  f.ui(UiMessage::ExpandPlayer);
  f.send(Message::AudioPrefs(AudioMessage::Open));
  for tab in [
    AudioTab::Enhance,
    AudioTab::Tempo,
    AudioTab::Effects,
    AudioTab::Equalizer,
    AudioTab::Sleep,
    AudioTab::Output,
  ] {
    f.send(Message::AudioPrefs(AudioMessage::Tab(tab)));
    f.check(&format!("audio-{tab:?}"));
  }
  f.driver.escape();

  for kind in [
    ImportKind::Spotify,
    ImportKind::Apple,
    ImportKind::Link,
    ImportKind::Yandex,
  ] {
    f.send(Message::Manage(ManageMessage::OpenImport(kind)));
    f.check(&format!("import-{kind:?}"));
    f.send(Message::Manage(ManageMessage::ImportMode(ImportMode::File)));
    f.check(&format!("import-{kind:?}-file"));
    f.driver.escape();
  }

  let track = f.driver.app.data.favorites[0].clone();
  for (name, command) in [
    ("add-to-playlist", TrackCommand::AddToPlaylist),
    ("download", TrackCommand::Download),
  ] {
    f.ui(UiMessage::Track(Box::new(track.clone()), command));
    f.check(name);
    f.driver.escape();
    f.driver.advance(SETTLE);
  }
  f.ui(UiMessage::NewPlaylist);
  f.check("new-playlist");
  f.driver.escape();

  assert!(f.english.is_empty(), "still in English: {:#?}", f.english);
}

/// Cover in two vertical halves, `side` pixels wide.
fn two_tone(side: u32, left: [u8; 3], right: [u8; 3]) -> Vec<u8> {
  let mut rgba = Vec::with_capacity((side * side * 4) as usize);
  for _ in 0..side {
    for x in 0..side {
      let [r, g, b] = if x < side / 2 { left } else { right };
      rgba.extend_from_slice(&[r, g, b, 255]);
    }
  }
  rgba
}

/// Gives the current track the immersive canvas of this cover, as the blur worker would, and waits for the fade.
fn immersive_backdrop(d: &mut Driver, left: [u8; 3], right: [u8; 3]) {
  const SIDE: u32 = 320;
  let key = d.app.immersive_bg_key().expect("immersive key");
  let canvas = blur::compute(SIDE, SIDE, &two_tone(SIDE, left, right), &key).expect("canvas");
  d.send(Message::BlurReady(key, Some(Arc::new(canvas))));
  // In the app, the layers follow every message: here the crossfade is started, then ended, by hand.
  d.app.sync_layers(d.app.now);
  d.advance(SETTLE);
  d.app.sync_layers(d.app.now);
}

/// Full-resolution pixels of the whole window.
fn pixels(d: &mut Driver, name: &str) -> image::RgbaImage {
  let path = d.snap_crop(name, Rectangle::with_size(SIZE));
  image::open(path).expect("snapshot").to_rgba8()
}

/// Fails on each point whose colour does not follow the backdrop: an opaque fill covers it there. The theme stays the
/// same, only the canvas changes.
fn assert_see_through(d: &mut Driver, name: &str, points: &[(f32, f32)]) {
  immersive_backdrop(d, [220, 30, 30], [220, 30, 30]);
  let red = pixels(d, &format!("{name}-over-red"));
  immersive_backdrop(d, [30, 60, 220], [30, 60, 220]);
  let blue = pixels(d, &format!("{name}-over-blue"));
  let opaque: Vec<_> = points
    .iter()
    .filter(|(x, y)| red.get_pixel(*x as u32, *y as u32) == blue.get_pixel(*x as u32, *y as u32))
    .collect();
  assert!(opaque.is_empty(), "{name}: opaque at {opaque:?}");
}

#[test]
#[ignore]
fn immersive_surfaces() {
  let mut d = Driver::new("immersive_surfaces", drive_app());
  d.send(Message::SetThemeMode(ThemeMode::Immersive));
  d.leave();
  // Page, sidebar, playback bar.
  assert_see_through(
    &mut d,
    "home",
    &[(800.0, 930.0), (135.0, 700.0), (320.0, 1070.0)],
  );
  d.send(Message::Ui(UiMessage::ExpandPlayer));
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  // Expanded player: its margin, its queue card, its bar.
  assert_see_through(
    &mut d,
    "expanded",
    &[(20.0, 500.0), (1240.0, 870.0), (400.0, 960.0)],
  );
}

/// Point of a round button beside its glyph: its own fill.
fn beside_the_glyph(d: &mut Driver, id: &'static str) -> (f32, f32) {
  let center = d.center(id);
  (center.x - 12.0, center.y)
}

#[test]
#[ignore]
fn glass_buttons() {
  let mut d = Driver::new("glass_buttons", drive_app());
  d.send(Message::SetThemeMode(ThemeMode::Immersive));
  immersive_cover(&mut d, [220, 120, 40], [40, 90, 200]);
  let open = |d: &mut Driver| {
    open_settings(d);
    d.advance(SETTLE);
    d.send(Message::Settings(SettingsMessage::Search(
      "immersive".to_string(),
    )));
    d.advance(SETTLE);
    d.click_text_nth("Configure", 0);
    d.advance(SETTLE);
  };
  let shots = |d: &mut Driver, name: &str| {
    for (view, go) in [
      ("home", Message::Navigate(Screen::Home)),
      (
        "playlist",
        Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())),
      ),
    ] {
      d.send(go);
      d.advance(SETTLE);
      d.leave();
      d.advance(SETTLE);
      d.snap_crop(&format!("{name}-{view}"), Rectangle::with_size(SIZE));
    }
  };
  assert!(d.app.glass_buttons(), "on by default");
  shots(&mut d, "glass");
  let points = [
    beside_the_glyph(&mut d, "bar-shuffle"),
    beside_the_glyph(&mut d, "bar-queue"),
    beside_the_glyph(&mut d, "bar-previous"),
  ];
  assert_see_through(&mut d, "playback-bar", &points);
  open(&mut d);
  d.click_id("immersive-glass");
  assert!(!d.app.glass_buttons());
  d.advance(SETTLE);
  d.snap("settings");
  d.click_id("settings-close");
  d.advance(SETTLE);
  shots(&mut d, "solid");
}

/// Theme and canvas of a two-tone cover, as playing it would set them.
fn immersive_cover(d: &mut Driver, left: [u8; 3], right: [u8; 3]) {
  const SIDE: u32 = 128;
  let mut png = std::io::Cursor::new(Vec::new());
  image::RgbaImage::from_raw(SIDE, SIDE, two_tone(SIDE, left, right))
    .expect("cover")
    .write_to(&mut png, image::ImageFormat::Png)
    .expect("png");
  let source = source_from_image(&png.into_inner()).expect("colour");
  d.send(Message::CoverColor(source));
  immersive_backdrop(d, left, right);
}

#[test]
#[ignore]
fn immersive() {
  let small = Size::new(1280.0, 720.0);
  let answer = recorded(include_str!(
    "../../riff-core/tests/fixtures/ytm_search_all-artist.json"
  ));
  let mut d = Driver::new("immersive", drive_app());
  d.send(Message::SetThemeMode(ThemeMode::Immersive));
  for (cover, left, right) in [
    ("light", [255, 255, 255], [255, 230, 0]),
    ("dark", [26, 16, 48], [10, 42, 48]),
  ] {
    let full = |d: &mut Driver, name: &str| {
      d.leave();
      d.advance(SETTLE);
      d.snap_crop(&format!("{cover}-{name}"), Rectangle::with_size(SIZE));
    };
    let both = |d: &mut Driver, name: &str| {
      full(d, name);
      d.resize(small);
      d.advance(SETTLE);
      d.snap_crop(&format!("{cover}-{name}-720"), Rectangle::with_size(small));
      d.resize(SIZE);
      d.advance(SETTLE);
    };
    d.send(Message::Navigate(Screen::Home));
    immersive_cover(&mut d, left, right);
    both(&mut d, "home");

    d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
    d.advance(SETTLE);
    both(&mut d, "playlist");

    search_for(&mut d, "daft punk");
    search_reply(&mut d, SearchFilter::All, answer.clone());
    full(&mut d, "search");

    d.send(Message::Navigate(Screen::Home));
    d.advance(SETTLE);
    open_settings(&mut d);
    d.advance(SETTLE);
    // The theme mode row is under the fold of Appearance: found by one of its words.
    d.send(Message::Settings(SettingsMessage::Search(
      "immersive".to_string(),
    )));
    d.advance(SETTLE);
    full(&mut d, "settings-theme");
    // "Configure" of the theme mode row.
    d.click_text_nth("Configure", 0);
    assert!(d.app.ui.prefs.immersive_open);
    d.advance(SETTLE);
    full(&mut d, "settings-configure");
    d.click_text_nth("Configure", 0);
    d.click_id("settings-close");
    d.advance(SETTLE);
  }
}

/// A 1366 x 768 laptop at 150 % leaves 911 x 512, then 464 above the task bar.
const SMALL_SIZES: [Size; 4] = [
  Size::new(1280.0, 720.0),
  Size::new(1366.0, 768.0),
  Size::new(911.0, 464.0),
  Size::new(800.0, 540.0),
];

/// Buttons of the playback bar around its central column, at every size of the window.
const BAR_BUTTONS: [&str; 7] = [
  "bar-like",
  "bar-dislike",
  "bar-jam",
  "bar-queue",
  "bar-lyrics",
  "bar-sound",
  "bar-mute",
];

/// Twenty characters: the playback bar shows them all on every laptop screen.
const LONG_TITLE: &str = "Midnight City Nights";

/// `library_app` as a user has it: the lyrics panel open and a track with a twenty-letter title.
fn laptop_app() -> riff_app::app::App {
  let mut app = library_app();
  app.settings.side_panel = riff_app::ui::SidePanel::Lyrics;
  let current = app.player.current.as_mut().expect("a current track");
  current.title = Some(LONG_TITLE.to_string());
  app
}

/// One PNG of the whole window at each size, at full resolution.
fn every_size(d: &mut Driver, page: &str) {
  for size in std::iter::once(SIZE).chain(SMALL_SIZES) {
    d.resize(size);
    d.advance(SETTLE);
    d.leave();
    d.snap_crop(
      &format!("{page}-{}x{}", size.width, size.height),
      Rectangle::with_size(size),
    );
  }
  d.resize(SIZE);
  d.advance(SETTLE);
}

fn open_saved_album(d: &mut Driver) {
  d.send(Message::Ui(UiMessage::OpenAlbum(Box::new(saved_album()))));
  let run = d.app.ui.album.run;
  let tracks: Vec<serde_json::Value> = (1..=13)
    .map(|rank| {
      serde_json::json!({
        "id": format!("ram-{rank}"),
        "title": format!("Memory {rank}"),
        "url": format!("https://exemple.invalid/ram-{rank}"),
        "duration": 200,
      })
    })
    .collect();
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::AlbumTracks { run },
    Ok(serde_json::json!({ "success": true, "tracks": tracks })),
  )));
  d.advance(SETTLE);
}

#[test]
#[ignore]
fn small_screens_pages() {
  let answer = recorded(include_str!(
    "../../riff-core/tests/fixtures/ytm_search_all-artist.json"
  ));
  let mut d = Driver::new("small_screens_pages", laptop_app());
  for lang in ["en", "fr"] {
    if lang == "fr" {
      d.app.i18n = I18n::load("fr", Path::new("absent")).into();
    }
    d.send(Message::Navigate(Screen::Home));
    every_size(&mut d, &format!("{lang}-home"));
    d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
    every_size(&mut d, &format!("{lang}-playlist"));
    for (screen, page) in [
      (Screen::Liked, "liked"),
      (Screen::Library, "files"),
      (Screen::History, "history"),
    ] {
      d.send(Message::Navigate(screen));
      every_size(&mut d, &format!("{lang}-{page}"));
    }
    open_saved_album(&mut d);
    every_size(&mut d, &format!("{lang}-album"));
    search_for(&mut d, "daft punk");
    search_reply(&mut d, SearchFilter::All, answer.clone());
    every_size(&mut d, &format!("{lang}-search"));
    d.send(Message::Navigate(Screen::Settings));
    every_size(&mut d, &format!("{lang}-settings"));
    d.send(Message::Navigate(Screen::Home));
    let playlists = std::mem::take(&mut d.app.data.playlists);
    every_size(&mut d, &format!("{lang}-home-import"));
    d.app.data.playlists = playlists;
  }
  // The import card follows the immersive backdrop, like the tiles under it.
  d.send(Message::SetThemeMode(ThemeMode::Immersive));
  immersive_cover(&mut d, [220, 30, 30], [30, 60, 220]);
  let playlists = std::mem::take(&mut d.app.data.playlists);
  every_size(&mut d, "immersive-home-import");
  d.app.data.playlists = playlists;
  // The panel over the page stays readable on the backdrop, and the expanded player keeps its controls.
  d.resize(SMALL_SIZES[2]);
  d.click_id("bar-lyrics");
  d.advance(SETTLE);
  d.leave();
  d.snap_crop("immersive-panel-over", Rectangle::with_size(SMALL_SIZES[2]));
  d.escape();
  d.send(Message::Ui(UiMessage::ExpandPlayer));
  every_size(&mut d, "expanded");
}

#[test]
#[ignore]
fn small_screens() {
  let mut d = Driver::new("small_screens", laptop_app());
  let title_width = |d: &mut Driver, size: Size| {
    let bar_top = size.height - playbar::HEIGHT;
    let texts = d.visible_texts();
    let title = texts
      .iter()
      .find(|(text, bounds)| text == LONG_TITLE && bounds.y >= bar_top);
    title.map_or(0.0, |(_, bounds)| bounds.width)
  };
  let whole = title_width(&mut d, SIZE);
  assert!(whole > 100.0, "title at 1920 x 1080: {whole}");
  for lang in ["en", "fr"] {
    if lang == "fr" {
      d.app.i18n = I18n::load("fr", Path::new("absent")).into();
    }
    for size in SMALL_SIZES {
      let at = format!("{lang} {}x{}", size.width, size.height);
      d.resize(size);
      d.advance(SETTLE);
      d.leave();
      // Twenty characters, down to a dozen in the least window.
      let least: f32 = if size.width < 900.0 { 90.0 } else { 140.0 };
      let title = title_width(&mut d, size);
      assert!(title >= least.min(whole - 0.5), "{at}: title of {title}");
      let names = d.visible_names();
      let shown = |id: &str| names.iter().any(|(name, _)| name == id);
      for id in BAR_BUTTONS {
        assert!(shown(id), "{at}: no {id}");
      }
      assert!(!shown("bar-more"), "{at}");
      for (name, bounds) in names.iter().filter(|(name, _)| name.starts_with("bar-")) {
        assert!(bounds.width >= 24.0, "{at}: {name} {bounds:?}");
        assert!(
          bounds.x + bounds.width <= size.width,
          "{at}: {name} {bounds:?}"
        );
      }
      let on_title = d.center("bar-title");
      d.right_click(on_title);
      d.advance(SETTLE);
      let labels = menu_labels(&d);
      let has = |label: &str| labels.contains(&d.app.i18n.t(label));
      for label in ["Download", "Share link", "Block track", "Expand player"] {
        assert!(has(label), "{at}: {label} in {labels:?}");
      }
      // The whole menu is inside the window: its first entry shows, and it scrolls when it is too tall.
      let first = labels[0].clone();
      let texts = d.visible_texts();
      assert!(
        texts.iter().any(|(text, _)| *text == first),
        "{at}: {first}"
      );
      d.snap_crop(
        &format!("{lang}-menu-{}", size.width),
        Rectangle::with_size(size),
      );
      d.escape();
      d.advance(SETTLE);
    }
  }
  // The header of a playlist keeps whole buttons: what does not fit is in its "..." menu.
  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  for size in SMALL_SIZES.into_iter().filter(|size| size.width > 900.0) {
    d.resize(size);
    d.advance(SETTLE);
    d.leave();
    let at = format!("{}x{}", size.width, size.height);
    let names = d.visible_names();
    let dots = names.iter().find(|(name, _)| name == "list-more");
    let (_, dots) = dots.unwrap_or_else(|| panic!("{at}: no list-more"));
    // Not squeezed. Its height can be cut by the bottom of the page.
    assert!(dots.width >= 36.0, "{at}: {dots:?}");
    d.click_id("list-more");
    let labels = menu_labels(&d);
    for label in ["Shuffle", "Start radio"] {
      assert!(labels.contains(&d.app.i18n.t(label)), "{at}: {labels:?}");
    }
    d.escape();
  }
  // Same for the headers with long French buttons: each keeps the width it has on a large screen.
  for (screen, label) in [
    (Screen::Library, "Add folder"),
    (Screen::Library, "Add files"),
    (Screen::History, "Clear history"),
  ] {
    let label = d.app.i18n.t(label);
    let width = |d: &mut Driver, size: Size| {
      d.resize(size);
      d.advance(SETTLE);
      let texts = d.visible_texts();
      let found = texts.iter().find(|(text, _)| *text == label);
      found.map_or(0.0, |(_, bounds)| bounds.width)
    };
    d.send(Message::Navigate(screen));
    let whole = width(&mut d, SIZE);
    assert!(whole > 40.0, "{label}: {whole}");
    for size in SMALL_SIZES.into_iter().filter(|size| size.width > 900.0) {
      let shown = width(&mut d, size);
      assert!(
        (shown - whole).abs() < 0.5,
        "{label}, {}: {shown}",
        size.width
      );
    }
  }
  // Under 1200 px the lyrics panel is closed; its button opens it over the page.
  d.resize(SMALL_SIZES[2]);
  d.advance(SETTLE);
  assert!(!d.app.panel_shown() && d.app.settings.side_panel == riff_app::ui::SidePanel::Lyrics);
  d.click_id("bar-lyrics");
  d.advance(SETTLE);
  assert!(d.app.panel_shown());
  d.snap_crop("panel-over", Rectangle::with_size(SMALL_SIZES[2]));
  d.app.lyrics.lyrics = None;
  d.snap_crop("panel-over-no-lyrics", Rectangle::with_size(SMALL_SIZES[2]));
  d.escape();
  assert!(!d.app.panel_shown() && d.app.settings.side_panel == riff_app::ui::SidePanel::Lyrics);
}

/// Replies of the core built from the pages of YouTube Music recorded in `riff-core`.
mod recorded {
  use riff_core::services::ytm_items::{self, YtmArtist, YtmItem, YtmList, YtmTrack};
  use serde_json::{Value, json};

  const ARTIST: &str = include_str!("../../riff-core/tests/fixtures/ytm_browse_artist.json");
  const RELEASES: &str = include_str!("../../riff-core/tests/fixtures/ytm_browse_releases.json");
  const ALBUM: &str = include_str!("../../riff-core/tests/fixtures/ytm_browse_album_long.json");

  fn document(text: &str) -> Value {
    serde_json::from_str(text).expect("recorded page")
  }

  fn tracks(tracks: &[YtmTrack]) -> Vec<Value> {
    tracks.iter().map(YtmTrack::to_json).collect()
  }

  fn lists(lists: &[YtmList]) -> Vec<Value> {
    lists.iter().map(YtmList::to_json).collect()
  }

  pub fn artist() -> Value {
    let page = ytm_items::parse_artist(&document(ARTIST)).expect("artist page");
    let more = |more: &Option<ytm_items::YtmMore>| {
      more
        .as_ref()
        .map(|m| json!({ "id": m.id, "params": m.params }))
    };
    json!({ "success": true, "artist": {
      "id": "UCRr1xG_2WIDs18a6cIiCxeA", "name": page.name, "bio": page.bio, "avatar": page.avatar,
      "banner": page.banner, "fans": page.fans, "isVerified": true, "radioId": page.radio_id,
      "songsId": page.songs_id, "tracks": tracks(&page.tracks), "albums": lists(&page.albums),
      "singles": lists(&page.singles), "videos": tracks(&page.videos),
      "playlists": lists(&page.playlists),
      "related": page.related.iter().map(YtmArtist::to_json).collect::<Vec<_>>(),
      "albumsMore": more(&page.albums_more), "singlesMore": more(&page.singles_more)
    } })
  }

  pub fn releases() -> Value {
    let items: Vec<Value> = ytm_items::parse_releases(&document(RELEASES))
      .iter()
      .map(YtmItem::to_json)
      .collect();
    json!({ "success": true, "items": items })
  }

  /// The album of 31 tracks, cut after the 20th to show a list that goes on.
  pub fn album() -> (Value, Value) {
    let page = ytm_items::parse_browse(&document(ALBUM));
    let rows: Vec<Value> = page
      .tracks
      .iter()
      .map(|(number, track)| {
        let mut value = track.to_json();
        // The route gives the rows of an album its artist.
        value["artist"] = json!(page.artist);
        value["no"] = json!(number);
        value
      })
      .collect();
    let (first, rest) = rows.split_at(20);
    let first = json!({ "success": true, "continuation": "next", "tracks": first, "album": {
      "id": "MPREb_7ltM34kr0mH", "title": page.title, "artist": page.artist, "year": page.year,
      "cover": page.cover } });
    let rest = json!({ "success": true, "complete": true, "tracks": rest });
    (first, rest)
  }
}

/// Asserts that the effects ask `path`, and returns the query.
fn requested(d: &mut Driver, path: &str) -> Vec<(String, String)> {
  d.take_effects()
    .into_iter()
    .find_map(|effect| match effect {
      Effect::CoreJson {
        path: found, query, ..
      } if found == path => Some(query),
      _ => None,
    })
    .unwrap_or_else(|| panic!("{path} not asked"))
}

#[test]
#[ignore]
fn artist_pages() {
  let mut d = Driver::new("artist_pages", drive_app());
  let small = Size::new(1280.0, 720.0);
  let answer = |d: &mut Driver, tag: ReplyTag, value: serde_json::Value| {
    d.send(Message::Ui(UiMessage::Reply(tag, Ok(value))));
    d.advance(SETTLE);
  };
  // The page at both sizes, then lower down.
  let both = |d: &mut Driver, name: &str, scrolls: &[f32]| {
    for (size, suffix) in [(SIZE, "1080"), (small, "720")] {
      d.resize(size);
      d.advance(SETTLE);
      d.leave();
      for (rank, y) in scrolls.iter().enumerate() {
        d.scroll_page("page-artist", *y);
        d.scroll_page("view-album", *y);
        d.snap_crop(
          &format!("{name}-{suffix}-{rank}"),
          Rectangle::with_size(size),
        );
      }
      d.scroll_page("page-artist", 0.0);
      d.scroll_page("view-album", 0.0);
    }
    d.resize(SIZE);
    d.advance(SETTLE);
  };

  d.send(Message::Navigate(Screen::Search));
  d.send(Message::Ui(UiMessage::SearchInput("daft punk".to_string())));
  d.send(Message::Ui(UiMessage::SearchSubmit));
  let token = d.app.ui.search.token;
  let found = serde_json::json!({ "success": true, "items": [], "top": {
    "kind": "artist", "id": "UCRr1xG_2WIDs18a6cIiCxeA", "name": "Daft Punk", "avatar": "", "fans": 72_400_000
  } });
  answer(
    &mut d,
    ReplyTag::Search {
      token,
      filter: SearchFilter::All,
    },
    found,
  );
  d.take_effects();
  d.click_id("search-top");
  let query = requested(&mut d, "/api/ytm/artist");
  assert_eq!(query[0].1, "UCRr1xG_2WIDs18a6cIiCxeA");

  let run = d.app.ui.artist.run;
  answer(&mut d, ReplyTag::Artist { run }, recorded::artist());
  both(&mut d, "artist", &[0.0, 620.0, 1240.0, 1860.0, 4000.0]);

  d.take_effects();
  d.click_id("show-all-songs");
  requested(&mut d, "/api/ytm/album");
  let songs: Vec<serde_json::Value> = (0..40)
    .map(|n| serde_json::json!({ "id": format!("song-{n}"), "title": format!("Song {n}"), "artist": "Daft Punk" }))
    .collect();
  answer(
    &mut d,
    ReplyTag::ArtistSongs { run },
    serde_json::json!({ "success": true, "tracks": songs }),
  );
  assert_eq!(d.app.ui.artist.tracks.len(), 40);
  d.click_text("Show less");
  assert!(!d.app.ui.artist.expanded);

  d.scroll_page("page-artist", 620.0);
  d.take_effects();
  d.click_id("show-all-albums");
  requested(&mut d, "/api/ytm/artist/releases");
  answer(
    &mut d,
    ReplyTag::ArtistReleases {
      run,
      shelf: riff_app::ui::ArtistShelf::Albums,
    },
    recorded::releases(),
  );
  assert_eq!(d.app.ui.artist.albums.len(), 26);
  both(&mut d, "discography", &[620.0, 1240.0]);
  d.scroll_page("page-artist", 620.0);
  d.click_id("show-all-albums");

  d.scroll_page("page-artist", 620.0);
  d.take_effects();
  // The grid of the discography is closed: the row holds the releases read.
  d.click_text("prime time of your life");
  assert_eq!(d.app.screen, Screen::Album);
  requested(&mut d, "/api/ytm/album");
  let run = d.app.ui.album.run;
  let (first, rest) = recorded::album();
  answer(&mut d, ReplyTag::AlbumTracks { run }, first);
  requested(&mut d, "/api/ytm/playlist");
  both(&mut d, "album-loading-more", &[0.0, 5000.0]);
  answer(&mut d, ReplyTag::AlbumMore { run }, rest);
  assert_eq!(d.app.ui.album.tracks.len(), 31);
  both(&mut d, "album", &[0.0, 600.0]);
  // Under 760 px of page: the card goes above the list, with its save button or the thumbs of a mix.
  for (size, kind) in [
    (Size::new(1000.0, 700.0), "Single"),
    (Size::new(800.0, 540.0), "Single"),
    (Size::new(1000.0, 700.0), "Daily Mix"),
  ] {
    d.app.ui.album.album.kind = Some(kind.to_string());
    d.resize(size);
    d.advance(SETTLE);
    for (rank, y) in [0.0, 600.0].into_iter().enumerate() {
      d.scroll_page("view-album", y);
      d.snap_crop(
        &format!(
          "album-narrow-{}-{}-{rank}",
          size.width,
          kind.replace(' ', "")
        ),
        Rectangle::with_size(size),
      );
    }
    d.scroll_page("view-album", 0.0);
  }
  d.resize(SIZE);
  d.advance(SETTLE);

  d.send(Message::Back);
  d.advance(SETTLE);
  assert_eq!(d.app.screen, Screen::Artist);
  d.scroll_page("page-artist", 4000.0);
  d.take_effects();
  // The card of the page, not the artist of the playback bar.
  d.click_text_nth("M83", 0);
  assert_eq!(d.app.ui.artist.name, "M83");
  let query = requested(&mut d, "/api/ytm/artist");
  assert_eq!(query[0].1, "UC0UUzwcmD3s1S7NYAxHfs1w");

  // Not found: the tracks of the library.
  let run = d.app.ui.artist.run;
  answer(
    &mut d,
    ReplyTag::Artist { run },
    serde_json::json!({ "success": false, "notFound": true }),
  );
  assert!(!d.app.ui.artist.tracks.is_empty());
  both(&mut d, "library", &[0.0]);

  // No network and nothing known: "Try again".
  d.send(Message::Ui(UiMessage::OpenArtist("Nobody".to_string())));
  let run = d.app.ui.artist.run;
  answer(
    &mut d,
    ReplyTag::Artist { run },
    serde_json::json!({ "success": false, "offline": true }),
  );
  both(&mut d, "offline", &[0.0]);
  d.take_effects();
  d.click_text("Try again");
  requested(&mut d, "/api/ytm/artist");
}

/// Slowed, nightcore and rain per track: a pill, the pin, the next track and back, at three window sizes.
#[test]
#[ignore]
fn track_sound() {
  const SIZES: [(Size, &str); 3] = [
    (SIZE, "1920"),
    (Size::new(1280.0, 720.0), "1280"),
    (Size::new(1000.0, 700.0), "1000"),
  ];
  fn each_size(d: &mut Driver, name: &str) {
    for (size, width) in SIZES {
      d.resize(size);
      d.advance(SETTLE);
      d.snap_crop(&format!("{name}-{width}"), Rectangle::with_size(size));
    }
    d.resize(SIZE);
    d.advance(SETTLE);
  }
  let mut d = Driver::new("track_sound", drive_app());
  d.click_text("Midnight City 1");
  d.advance(SETTLE);
  d.click_id("expanded-tab-sound");
  d.advance(SETTLE);
  d.click_id("track-pill-p-slowed-rain");
  assert_eq!(d.app.lit_track_preset(), Some("p_slowed_rain"));
  d.click_id("track-pin");
  assert_eq!(d.app.data.track_sounds.len(), 1);
  d.hover(NEUTRAL);
  each_size(&mut d, "expanded");

  d.click_id("bar-next");
  assert_eq!(d.app.lit_track_preset(), Some("p_default"));
  assert!(!d.app.track_sound_pinned());
  d.snap("next-track");
  d.click_id("bar-previous");
  assert_eq!(d.app.lit_track_preset(), Some("p_slowed_rain"));
  assert!(d.app.track_sound_pinned());
  d.snap("back");

  d.send(Message::AudioPrefs(AudioMessage::Open));
  assert!(d.app.ui.expanded.open, "it is one of its tabs");
  d.escape();
  d.advance(SETTLE);
  d.send(Message::AudioPrefs(AudioMessage::Open));
  assert!(d.app.sound_window_open());
  let card = Point::new(SIZE.width - 250.0, SIZE.height - 300.0);
  d.send(Message::AudioPrefs(AudioMessage::Tab(AudioTab::Output)));
  // Where "This track" gives way to the general list.
  d.wheel(card, -5.0);
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  each_size(&mut d, "presets-all");
  d.wheel(card, 40.0);
  for (tab, name) in [
    (AudioTab::Output, "presets"),
    (AudioTab::Effects, "effects"),
  ] {
    d.send(Message::AudioPrefs(AudioMessage::Tab(tab)));
    d.hover(NEUTRAL);
    each_size(&mut d, name);
    // The rest of the tab, below the fold of the card.
    d.wheel(card, -40.0);
    d.advance(SETTLE);
    d.hover(NEUTRAL);
    each_size(&mut d, &format!("{name}-end"));
  }
  // The longest labels.
  d.app.i18n = std::sync::Arc::new(I18n::load("fr", Path::new("absent")));
  d.send(Message::AudioPrefs(AudioMessage::Tab(AudioTab::Output)));
  each_size(&mut d, "presets-fr");
  d.send(Message::Ui(UiMessage::ExpandPlayer));
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  each_size(&mut d, "expanded-fr");
}

/// Ten sliders of the equalizer, with their gains and frequencies, inside the window and cut by no scrollable.
fn assert_sliders_in_window(d: &mut Driver) {
  use riff_app::theme::tokens::audio::{EQ_FADER_HEIGHT, EQ_VALUE_HEIGHT};
  let card = d.bounds("sound-window");
  for band in 0..10 {
    let (whole, visible) = d.whole_and_visible(&format!("eq-band-{band}"));
    // The intersection with the viewport rounds: compared to a hundredth of a pixel.
    let cut = visible.is_none_or(|seen| (seen.height - whole.height).abs() > 0.01);
    assert!(!cut, "slider {band} is cut: {visible:?} of {whole:?}");
    assert!(
      whole.is_within(&card),
      "slider {band}: {whole:?} in {card:?}"
    );
    assert!(
      whole.height > EQ_VALUE_HEIGHT + EQ_FADER_HEIGHT + 10.0,
      "slider {band} squeezed: {whole:?}"
    );
  }
  for frequency in ["32", "1k", "16k"] {
    let shown = d.visible_texts().into_iter().any(|(content, bounds)| {
      content == frequency && bounds.height > 10.0 && bounds.is_within(&card)
    });
    assert!(shown, "frequency {frequency}");
  }
}

/// The curve pills and the ten sliders at both sizes, dark and light, in English, in French and under the note of a jam.
#[test]
#[ignore]
fn equalizer() {
  let mut d = Driver::new("equalizer", drive_app());
  d.click_id("bar-sound");
  d.click_text("Equalizer");
  d.click_id("eq-curve-night");
  assert_eq!(d.app.active_curve(), Some(EqCurve::Night));
  assert_eq!(d.app.ui.audio.live.eq_bands, EqCurve::Night.bands());
  d.click_id("eq-curve-vocal");
  assert_eq!(d.app.active_curve(), Some(EqCurve::Vocal));
  let shots = |d: &mut Driver, name: &str| {
    for (size, height) in [(SIZE, "1080"), (Size::new(1280.0, 720.0), "720")] {
      d.resize(size);
      d.advance(SETTLE);
      let card = d.bounds("sound-window");
      // The note of a jam pushes the sliders under the fold of a small window.
      d.wheel(card.center(), if name == "fr-jam" { -40.0 } else { 0.0 });
      d.hover(Point::new(10.0, 10.0));
      assert_sliders_in_window(d);
      d.snap_crop(&format!("{name}-{height}"), card);
    }
    d.resize(SIZE);
    d.advance(SETTLE);
  };
  d.send(Message::SetThemeMode(ThemeMode::Dark));
  shots(&mut d, "dark");
  // A slider moved by hand puts every pill out; full gains are the widest texts.
  d.send(Message::AudioPrefs(AudioMessage::Set(
    SoundField::Band(0),
    12.0,
  )));
  d.send(Message::AudioPrefs(AudioMessage::Set(
    SoundField::Band(9),
    -12.0,
  )));
  assert_eq!(d.app.active_curve(), None);
  d.send(Message::SetThemeMode(ThemeMode::Light));
  shots(&mut d, "light");
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.app.jam = Some(Box::new(JamState::new(Role::Host, "Ana")));
  shots(&mut d, "fr-jam");
  d.click_id("eq-curve-flat");
  assert_eq!(d.app.active_curve(), Some(EqCurve::Flat));
  d.snap("flat");
}

/// Screen of the invite links: the question of a link, then the host panel with "Copy link" and the Discord switch,
/// at both sizes, in English and French.
#[test]
#[ignore]
fn jam_link() {
  let mut app = drive_app();
  app.settings.jam_name = "Lea".into();
  let mut d = Driver::new("jam_link", app);
  let code = JamCode::parse("K7Q-M2X").expect("code");
  let shots = |d: &mut Driver, name: &str| {
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      d.resize(size);
      d.advance(SETTLE);
      d.hover(Point::new(10.0, 10.0));
      d.snap_crop(
        &format!("{name}-{}", size.height),
        Rectangle::new(Point::ORIGIN, size),
      );
    }
    d.resize(SIZE);
    d.advance(SETTLE);
  };
  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    d.app.jam = None;
    d.app.ui.side_tool = None;

    d.send(Message::Jam(JamMessage::Invited(code.clone())));
    shots(&mut d, &format!("{lang}-question"));
    let cancel = d.app.i18n.t("Cancel");
    d.click_text(&cancel);
    assert!(d.app.dialog.is_none() && d.app.jam.is_none());

    // An Enter typed as the question appears does not connect: "Cancel" has the focus.
    d.take_effects();
    d.send(Message::Jam(JamMessage::Invited(code.clone())));
    d.focus_overlay();
    assert!(d.key(keyboard::Key::Named(key::Named::Enter), None));
    assert!(d.app.dialog.is_none() && d.app.jam.is_none(), "{lang}");

    d.send(Message::Jam(JamMessage::Invited(code.clone())));
    let join = d.app.i18n.t("Join");
    d.click_text(&join);
    assert!(d.take_effects().iter().any(|effect| matches!(
      effect,
      Effect::JamJoin { ticket, .. } if ticket == "K7Q-M2X"
    )));
    assert!(d.app.jam_is_guest());
    assert_eq!(d.app.side_shown(), SidePanel::Jam);

    d.app.jam = None;
    d.send(Message::Jam(JamMessage::Start));
    let hosting = JamEvent::Hosting {
      ticket: "K7Q-M2X".into(),
    };
    d.send(Message::Jam(JamMessage::Event(1, Box::new(hosting))));
    d.advance(SETTLE);
    d.click_id("jam-discord");
    assert_eq!(d.app.jam_discord_code(), Some(code.clone()));
    d.take_effects();
    d.click_id("jam-copy-link");
    assert!(d.take_effects().contains(&Effect::CopyText(
      "https://pouskit.github.io/riff-rs/jam/#K7Q-M2X".into()
    )));
    shots(&mut d, &format!("{lang}-host"));
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      d.resize(size);
      d.advance(SETTLE);
      for name in ["jam-copy-link", "jam-discord"] {
        let (whole, visible) = d.whole_and_visible(name);
        let cut = visible.map_or(f32::MAX, |visible| {
          (whole.width - visible.width).max(whole.height - visible.height)
        });
        assert!(cut < 0.5, "{name} cut at {size:?} in {lang}");
      }
    }
    d.resize(SIZE);
  }
  // The old long code has no link.
  let long = "riffjam".repeat(20);
  d.app.jam.as_mut().expect("jam").ticket = Some(long);
  d.advance(SETTLE);
  let names = d.visible_names();
  assert!(names.iter().all(|(name, _)| name != "jam-copy-link"));
  assert!(names.iter().all(|(name, _)| name != "jam-discord"));
}

/// "Remove" of a guest, its question, in English then in French.
#[test]
#[ignore]
fn jam_remove_guest() {
  let mut app = drive_app();
  app.settings.jam_name = "Lea".into();
  let mut d = Driver::new("jam_remove_guest", app);
  let guest = |id, name: &str| Participant {
    id,
    name: name.to_string(),
    host: id == 0,
    blind: true,
  };
  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    d.app.jam = None;
    d.send(Message::Jam(JamMessage::Start));
    for event in [
      JamEvent::Hosting {
        ticket: "K7Q-M2X".into(),
      },
      JamEvent::Participants(vec![
        guest(0, "Lea"),
        guest(1, "Alice"),
        guest(2, "A guest with a very long name"),
      ]),
    ] {
      d.send(Message::Jam(JamMessage::Event(1, Box::new(event))));
    }
    d.app.ui.side_tool = Some(SidePanel::Jam);
    d.resize(Size::new(1280.0, 720.0));
    d.advance(SETTLE);
    d.hover(Point::new(10.0, 10.0));
    d.snap(&format!("{lang}-panel"));
    assert!(
      d.visible_names()
        .iter()
        .all(|(name, _)| name != "jam-kick-0")
    );

    d.take_effects();
    d.click_id("jam-kick-1");
    d.advance(SETTLE);
    d.snap(&format!("{lang}-question"));
    let remove = d.app.i18n.t("Remove");
    // The last one is the button of the question.
    d.click_text(&remove);
    assert!(d.app.dialog.is_none());
    assert!(d.take_effects().contains(&Effect::JamSend(JamOut::Kick(1))));
  }
}

// ------------------------------------------------------------------ Explore page

/// The answers of the core to the recorded responses of YouTube Music (`riff-core/tests/fixtures`).
const EXPLORE_CHARTS: &str = include_str!("data/explore_charts.json");
const EXPLORE_MOODS: &str = include_str!("data/explore_moods.json");
const EXPLORE_MOOD: &str = include_str!("data/explore_mood.json");
const EXPLORE_ALBUMS: &str = include_str!("data/explore_albums.json");

fn explore_message(message: ExploreMessage) -> Message {
  Message::Ui(UiMessage::Explore(message))
}

fn explore_reply(d: &mut Driver, tag: ReplyTag, body: &str) {
  let value = serde_json::from_str(body).expect("JSON");
  d.send(Message::Ui(UiMessage::Reply(tag, Ok(value))));
}

/// The paths asked to the core since the last call.
fn asked_paths(d: &mut Driver) -> Vec<&'static str> {
  d.take_effects()
    .into_iter()
    .filter_map(|effect| match effect {
      Effect::CoreJson { path, .. } => Some(path),
      _ => None,
    })
    .collect()
}

fn explore_driver(scenario: &str) -> Driver {
  let mut app = drive_app();
  app.ui.explore.system_region = Some(Some("FR".to_string()));
  app.ui.home.trending.clear();
  Driver::new(scenario, app)
}

fn fill_explore(d: &mut Driver) {
  let token = d.app.ui.explore.charts.token;
  explore_reply(d, ReplyTag::Charts { token }, EXPLORE_CHARTS);
  let token = d.app.ui.explore.moods.token;
  explore_reply(d, ReplyTag::Moods { token }, EXPLORE_MOODS);
  let token = d.app.ui.explore.albums.token;
  explore_reply(d, ReplyTag::NewAlbums { token }, EXPLORE_ALBUMS);
}

fn scroll_explore(d: &mut Driver, id: &'static str, y: f32) {
  d.scroll_page(id, y);
  d.send(explore_message(ExploreMessage::Scrolled(y)));
}

fn shown(d: &mut Driver, label: &str) -> bool {
  let label = d.app.i18n.t(label);
  d.visible_texts().iter().any(|(text, _)| *text == label)
}

/// Loading, the whole page, the page of a mood and back, at one window size and theme.
fn explore_tour(scenario: &str, size: Size, theme: ThemeMode, lang: &str) {
  let mut d = explore_driver(scenario);
  d.app.i18n = Arc::new(I18n::load(lang, Path::new("no-cache")));
  d.send(Message::SetThemeMode(theme));
  d.resize(size);
  d.send(explore_message(ExploreMessage::Resized {
    width: size.width - 300.0,
    height: size.height - 150.0,
  }));
  d.take_effects();
  d.click_id("nav-explore");
  assert_eq!(d.app.screen, Screen::Explore);
  assert_eq!(
    asked_paths(&mut d),
    ["/api/ytm/charts", "/api/ytm/moods", "/api/ytm/new-albums"]
  );
  d.leave();
  d.snap("loading");
  fill_explore(&mut d);
  d.leave();
  d.snap("page");
  for label in ["Explore", "Trending", "Charts"] {
    assert!(shown(&mut d, label), "{label}");
  }
  for (step, y) in [("moods", 600.0), ("genres", 1100.0), ("bottom", 4000.0)] {
    scroll_explore(&mut d, "page-explore", y);
    d.snap(step);
  }
  assert!(shown(&mut d, "Popular artists"));
  scroll_explore(&mut d, "page-explore", 600.0);
  d.click_id("explore-mood-0");
  assert_eq!(d.app.screen, Screen::Mood);
  let run = d.app.ui.mood.run;
  d.leave();
  d.snap("mood-loading");
  explore_reply(&mut d, ReplyTag::Mood { run }, EXPLORE_MOOD);
  d.leave();
  d.snap("mood");
  // The page starts at its top, whatever the scroll of the one it was opened from.
  assert!(shown(&mut d, "Back"));
  d.take_effects();
  d.escape();
  assert_eq!(d.app.screen, Screen::Explore);
  assert!(asked_paths(&mut d).is_empty(), "kept");
  d.leave();
  d.snap("back");
}

#[test]
#[ignore]
fn explore_page() {
  explore_tour("explore_dark", SIZE, ThemeMode::Dark, "en");
  explore_tour("explore_light_fr", SIZE, ThemeMode::Light, "fr");
  let small = Size::new(1280.0, 720.0);
  explore_tour("explore_720_dark_fr", small, ThemeMode::Dark, "fr");
  explore_tour("explore_720_light", small, ThemeMode::Light, "en");
}

#[test]
#[ignore]
fn explore_states() {
  let mut d = explore_driver("explore_states");
  d.click_id("nav-explore");
  let token = d.app.ui.explore.albums.token;
  let offline = r#"{"success":false,"offline":true,"error":"Offline: no internet connection"}"#;
  explore_reply(&mut d, ReplyTag::NewAlbums { token }, offline);
  let token = d.app.ui.explore.charts.token;
  explore_reply(&mut d, ReplyTag::Charts { token }, EXPLORE_CHARTS);
  d.leave();
  d.snap("one-block-down");
  d.take_effects();
  d.app.ui.home.trending.clear();
  d.app.ui.explore.charts.data = None;
  let token = d.app.ui.explore.charts.token;
  explore_reply(&mut d, ReplyTag::Charts { token }, offline);
  let token = d.app.ui.explore.moods.token;
  explore_reply(&mut d, ReplyTag::Moods { token }, offline);
  d.leave();
  d.snap("offline");
  assert!(shown(&mut d, "Offline: no internet connection"));
  d.click_text("Try again");
  assert_eq!(asked_paths(&mut d).len(), 3);
  fill_explore(&mut d);
  d.click_id("explore-country");
  d.snap("countries");
  d.pick("explore-country", 0, 69);
  d.leave();
  // The first by name in English.
  assert_eq!(d.app.settings.explore_country.as_deref(), Some("AR"));
  d.snap("country-picked");
}

/// "Home" and "Explore" in the narrowest expanded bar, high and low window, and "Radio" on the home.
#[test]
#[ignore]
fn explore_navigation() {
  let mut app = drive_app();
  app.data.sidebar_width = 256;
  let mut d = Driver::new("explore_navigation", app);
  let cache = std::env::temp_dir().join(format!("riff-drive-de-{}", std::process::id()));
  std::fs::create_dir_all(&cache).expect("folder");
  std::fs::write(
    cache.join("de.json"),
    r#"{"Home":"Startseite","Explore":"Entdecken"}"#,
  )
  .expect("cache");
  for (lang, step) in [("fr", "french"), ("de", "german")] {
    d.app.i18n = Arc::new(I18n::load(lang, &cache));
    for size in [SIZE, Size::new(1280.0, 600.0)] {
      d.resize(size);
      d.leave();
      d.snap_crop(
        &format!("{step}-{}", size.height),
        Rectangle::new(Point::ORIGIN, Size::new(300.0, 160.0)),
      );
    }
  }
  std::fs::remove_dir_all(&cache).expect("folder");
  d.app.i18n = Arc::new(I18n::load("fr", Path::new("no-cache")));
  d.resize(SIZE);
  d.snap("home");
  d.click_id("home-radio");
  assert!(d.app.player.my_wave);
}

/// Types `text` in the focused field, one real keystroke per character.
fn type_keys(d: &mut Driver, text: &str) {
  for c in text.chars() {
    let c = c.to_string();
    assert!(d.key(keyboard::Key::Character(c.as_str().into()), Some(&c)));
  }
}

/// The arrow goes past the focused field to the global shortcuts, which send `SearchMove`.
fn arrow(d: &mut Driver, down: bool) {
  let key = if down {
    key::Named::ArrowDown
  } else {
    key::Named::ArrowUp
  };
  assert!(
    !d.key(keyboard::Key::Named(key), None),
    "the field takes the arrow"
  );
  d.send(Message::Ui(UiMessage::SearchMove(down)));
}

fn whole(d: &mut Driver, name: &str, size: Size) {
  d.advance(SETTLE);
  d.snap_crop(name, Rectangle::new(Point::ORIGIN, size));
}

#[test]
#[ignore]
fn search_bar() {
  let mut app = library_app();
  app.data.platform = "ytmusic".to_string();
  app.data.record_search_artist("Night Drive", None, true, 1);
  app.data.record_search_query("night songs", None, 2);
  let mut d = Driver::new("search_bar", app);

  d.click_id("riff-search");
  type_keys(&mut d, "n");
  assert!(shows(&mut d, "Your library"));
  // Six library lines fill the panel: the history is below them, reached by scrolling.
  assert!(!d.app.ui.search.history.is_empty());
  assert!(d.app.ui.search.ask);
  assert!(
    !d.take_effects()
      .iter()
      .any(|effect| matches!(effect, Effect::CoreJson { .. } | Effect::SuggestWait(..))),
    "nothing is sent before the answer"
  );
  whole(&mut d, "question", SIZE);

  d.click_id("search-allow");
  assert_eq!(d.app.settings.search_suggestions, Some(true));
  type_keys(&mut d, "ig");
  let token = d.app.ui.search.suggest_token;
  d.send(Message::Ui(UiMessage::SuggestDue(token)));
  assert!(d.take_effects().iter().any(|effect| matches!(
    effect,
    Effect::CoreJson {
      path: "/api/ytm/suggest",
      ..
    }
  )));
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::Suggest { token },
    Ok(serde_json::json!({ "success": true, "suggestions": [
      "night road", "night city", "nightcall", "night drive playlist", "nightcore"
    ] })),
  )));
  assert_eq!(d.app.ui.search.suggestions.len(), 5);
  whole(&mut d, "three-parts", SIZE);

  arrow(&mut d, true);
  arrow(&mut d, true);
  assert_eq!(d.app.ui.search.selected, Some(1));
  whole(&mut d, "second-line-chosen", SIZE);
  arrow(&mut d, false);
  arrow(&mut d, false);
  let last = d.app.ui.search.panel_rows().len() - 1;
  assert_eq!(d.app.ui.search.selected, Some(last));
  whole(&mut d, "last-line-scrolled-into-view", SIZE);

  d.resize(Size::new(1280.0, 720.0));
  whole(&mut d, "small-window", Size::new(1280.0, 720.0));
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.app.settings.search_suggestions = None;
  d.send(Message::Ui(UiMessage::SearchFocus));
  let rows = d.app.ui.search.panel_rows().len();
  for _ in 0..rows {
    arrow(&mut d, true);
  }
  whole(
    &mut d,
    "small-window-french-question",
    Size::new(1280.0, 720.0),
  );
  d.resize(SIZE);
  d.app.i18n = I18n::default().into();
  d.app.settings.search_suggestions = Some(true);

  // The field keeps Escape: the app reads it all the same.
  d.click_id("riff-search");
  assert!(d.key(keyboard::Key::Named(key::Named::Escape), None));
  d.send(Message::Ui(UiMessage::SearchEscape));
  assert!(!d.app.ui.search.history_open);

  d.click_id("riff-search");
  d.send(Message::Ui(UiMessage::SearchInput(String::new())));
  d.take_effects();
  d.send(Message::Ui(UiMessage::SearchInput(
    "https://music.youtube.com/watch?v=djTfNImhseM&list=PLabc&si=x".to_string(),
  )));
  assert!(shows(&mut d, "Open the whole playlist"));
  let tag = d
    .take_effects()
    .into_iter()
    .find_map(|effect| match effect {
      Effect::CoreJson {
        tag,
        path: "/api/ytm-songs",
        ..
      } => Some(tag),
      _ => None,
    })
    .expect("the video is named");
  d.send(Message::Ui(UiMessage::Reply(
    tag,
    Ok(serde_json::json!({ "success": true, "tracks": [{
      "id": "djTfNImhseM", "title": "Pasted remix", "artist": "Gremlin$", "duration": 158,
      "url": "https://www.youtube.com/watch?v=djTfNImhseM", "platform": "youtube"
    }] })),
  )));
  whole(&mut d, "pasted-link-with-list", SIZE);
  d.click_id("search-open-list");
  assert_eq!(d.app.screen, Screen::Album);
  whole(&mut d, "playlist-waiting", SIZE);

  d.click_id("riff-search");
  type_keys(&mut d, "night");
  d.click_id("search-row-0");
  assert_eq!(d.app.screen, Screen::PlaylistDetail);
}

/// The two rows of "Night road" picked with the pointer, then removed.
fn remove_two(d: &mut Driver) {
  d.send(Message::Ui(UiMessage::Modifiers(
    keyboard::Modifiers::COMMAND,
  )));
  d.click_text_nth("Midnight City 1", 0);
  d.click_text("Blinding Lights 1");
  d.send(Message::Ui(UiMessage::Modifiers(
    keyboard::Modifiers::default(),
  )));
  d.send(Message::Ui(UiMessage::SelectionRemove));
  assert_eq!(night_road(d).len(), 12);
  d.advance(SETTLE);
}

fn night_road(d: &Driver) -> Vec<String> {
  d.app
    .data
    .playlist("pl-1")
    .expect("playlist")
    .tracks
    .iter()
    .filter_map(|track| track.id.clone())
    .collect()
}

/// The frames of the exit of the toast: they reach the app without `update`.
fn toast_gone(d: &mut Driver) {
  d.advance(SETTLE);
  d.app.animation_tick(d.app.now, &[0; FREQ_BINS]);
}

/// "Undo" in the toast after a removal, with the pointer then with the keyboard.
#[test]
#[ignore]
fn undo() {
  let mut d = Driver::new("undo", drive_app());
  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  let whole_list = night_road(&d);
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    for lang in ["en", "fr"] {
      d.resize(size);
      d.app.i18n = I18n::load(lang, Path::new("absent")).into();
      let top = Rectangle::new(
        Point::new(size.width / 2.0 - 260.0, 0.0),
        Size::new(520.0, 80.0),
      );
      let tag = format!("{lang}-{}", size.height);

      remove_two(&mut d);
      d.leave();
      whole(&mut d, &format!("removed-{tag}"), size);
      let word = d.center("toast-undo");
      d.hover(word);
      assert!(
        d.app
          .toasts
          .active
          .as_ref()
          .is_some_and(|toast| toast.paused)
      );
      d.snap_crop(&format!("hovered-{tag}"), top);
      d.click_id("toast-undo");
      assert_eq!(night_road(&d), whole_list, "clicked");
      d.leave();
      toast_gone(&mut d);
      assert!(d.app.toasts.active.is_none() && d.app.undo.is_none());

      remove_two(&mut d);
      d.tab(true);
      d.snap_crop(&format!("focused-{tag}"), top);
      assert!(d.key(keyboard::Key::Named(key::Named::Enter), None));
      assert_eq!(night_road(&d), whole_list, "Enter on the focused word");
      toast_gone(&mut d);

      d.app.player.set_shuffle(true);
      let queue = d.app.player.queue.clone();
      d.send(Message::Ui(UiMessage::RenewQueue));
      d.advance(SETTLE);
      d.snap_crop(&format!("queue-refreshed-{tag}"), top);
      assert_ne!(d.app.player.queue, queue);
      d.click_id("toast-undo");
      assert_eq!(d.app.player.queue, queue);
      d.app.player.set_shuffle(false);
      toast_gone(&mut d);
    }
  }
}

/// The check of the downloads folder the window asked for, answered with what is `present`.
fn answer_downloaded(d: &mut Driver, present: &[bool]) {
  let effects = d.take_effects();
  let token = effects.iter().find_map(|effect| match effect {
    Effect::CoreJson {
      tag: ReplyTag::Downloaded { token },
      path: "/api/downloaded",
      ..
    } => Some(*token),
    _ => None,
  });
  let files: Vec<_> = present.iter().map(|here| here.then_some("x.mp3")).collect();
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::Downloaded {
      token: token.expect("the folder is checked"),
    },
    Ok(serde_json::json!({ "files": files })),
  )));
}

/// The window at both sizes, in English then in French, at full resolution.
fn download_captures(d: &mut Driver, name: &str) {
  for lang in ["en", "fr"] {
    d.app.i18n = Arc::new(I18n::load(lang, Path::new("absent")));
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      d.resize(size);
      d.advance(SETTLE);
      d.leave();
      d.snap_crop(
        &format!("{name}-{lang}-{}", size.height),
        Rectangle::with_size(size),
      );
    }
  }
  d.app.i18n = Arc::new(I18n::default());
  d.resize(SIZE);
  d.advance(SETTLE);
}

#[test]
#[ignore]
fn download_missing() {
  use riff_app::download_ui::DownloadMessage;
  use riff_app::ui::ListRef;
  let mut app = drive_app();
  let playlist = &mut app.data.playlists[0];
  playlist.tracks.truncate(3);
  let one = playlist.tracks[0].clone();
  let mut d = Driver::new("download_missing", app);
  d.send(tools_reply("installed", "installed", "idle", 0));
  let download_all = Message::Ui(UiMessage::List(
    Box::new(ListRef::Playlist("pl-1".to_string())),
    riff_app::ui::ListCommand::DownloadAll,
  ));

  d.take_effects();
  d.send(download_all.clone());
  d.snap("checking");
  answer_downloaded(&mut d, &[false, true, false]);
  assert!(shows(&mut d, "1 already here, 2 to download"));
  download_captures(&mut d, "one-here");
  d.click_id("download-again");
  assert!(shows(&mut d, "1 already here, 3 to download"));
  download_captures(&mut d, "again");
  d.click_id("download-again");
  d.take_effects();
  d.click_text("Download");
  let token = d.app.ui.download.token;
  assert!(shows(&mut d, "Downloading 1/2"));
  assert!(shows(&mut d, "3 tracks"));
  download_captures(&mut d, "running");
  for token in [token, token + 1] {
    d.send(Message::Download(DownloadMessage::Finished(
      token,
      Ok("x.mp3".to_string()),
    )));
  }
  assert_eq!(d.app.ui.modal, None);
  d.snap("done");

  d.take_effects();
  d.send(download_all);
  answer_downloaded(&mut d, &[true, true, true]);
  assert!(shows(&mut d, "All these tracks are already here."));
  d.take_effects();
  d.click_text("Download");
  assert!(d.take_effects().is_empty(), "the button is off");
  download_captures(&mut d, "all-here");
  d.click_text("Close");

  d.send(Message::Download(DownloadMessage::Open(Box::new(one))));
  answer_downloaded(&mut d, &[true]);
  assert!(shows(&mut d, "Already in your downloads"));
  download_captures(&mut d, "single");
  d.take_effects();
  d.click_text("Open folder");
  assert!(d.take_effects().contains(&Effect::OpenDownloadsFolder));
}

#[test]
#[ignore]
fn karaoke_vocals() {
  const LOWER: &str = "tvk-vocals";
  let mut d = Driver::new("karaoke_vocals", drive_app());
  d.send(Message::Lyrics(LyricsMessage::OpenTvk));
  assert!(d.app.lyrics.tvk_open, "the fixture has synced lyrics");
  for (size, tag) in [(SIZE, "1920"), (Size::new(1280.0, 720.0), "1280")] {
    d.resize(size);
    d.app.i18n = I18n::default().into();
    d.advance(SETTLE);
    let corner = Rectangle::new(Point::new(size.width - 260.0, 0.0), Size::new(260.0, 130.0));
    d.hover(Point::new(size.width / 2.0, size.height / 2.0));
    d.take_effects();
    d.snap(&format!("off-{tag}"));
    d.snap_crop(&format!("off-corner-{tag}"), corner);

    d.app.toasts = Default::default();
    d.click_id(LOWER);
    assert!(d.app.lyrics.vocals_lowered.is_some());
    assert!(d.take_effects().contains(&Effect::AudioVocals(true)));
    d.advance(SETTLE);
    d.snap_crop(&format!("on-tooltip-{tag}"), corner);
    d.hover(Point::new(size.width / 2.0, size.height / 2.0));
    d.advance(SETTLE);
    d.snap(&format!("on-{tag}"));
    d.snap_crop(&format!("on-corner-{tag}"), corner);

    for (lang, i18n) in [
      ("en", I18n::default()),
      ("fr", I18n::load("fr", Path::new("absent"))),
    ] {
      d.app.i18n = i18n.into();
      if d.app.lyrics.vocals_lowered.is_none() {
        d.click_id(LOWER);
      }
      let at = d.center(LOWER);
      d.hover(at);
      d.advance(SETTLE);
      d.snap_crop(&format!("tooltip-on-{lang}-{tag}"), corner);
      d.take_effects();
      d.send(Message::Audio(riff_audio::Event::VocalsMono));
      assert!(d.app.lyrics.vocals_lowered.is_none());
      let toast = d
        .take_effects()
        .into_iter()
        .find_map(|effect| match effect {
          Effect::Toast(text, kind) => Some((text, kind)),
          _ => None,
        });
      let (text, kind) = toast.expect("the mono track is told");
      let shown = d.app.i18n.t(&text);
      assert_eq!(shown != text, lang == "fr", "{shown}");
      // The bench runs no timer: a notification stays until it is dropped by hand.
      d.app.toasts = Default::default();
      d.send(Message::ShowToast(text, kind, None));
      d.advance(SETTLE);
      let active = d.app.toasts.active.as_ref().map(|toast| &toast.message);
      assert_eq!(active, Some(&shown));
      d.snap(&format!("mono-{lang}-{tag}"));
      d.snap_crop(&format!("tooltip-off-{lang}-{tag}"), corner);
      d.app.toasts = Default::default();
      d.hover(Point::new(size.width / 2.0, size.height / 2.0));
      d.advance(SETTLE);
    }
  }
}

/// The "Vocal removal" slider of the style panel, at the narrowest size, in French.
#[test]
#[ignore]
fn karaoke_vocal_removal() {
  let mut d = Driver::new("karaoke_vocal_removal", drive_app());
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.send(Message::Lyrics(LyricsMessage::OpenTvk));
  d.send(Message::Lyrics(LyricsMessage::Tvk(TvkMessage::SetPanel(
    true,
  ))));
  d.resize(Size::new(1280.0, 720.0));
  d.advance(SETTLE);
  d.snap("panel");
  let label = d.app.i18n.t("Vocal removal");
  let names = d.visible_texts();
  assert!(
    names.iter().any(|(text, _)| *text == label),
    "{label}: {names:?}"
  );
}

/// An album link pasted in the search field: loading, page, album absent from YouTube Music, then a dead link.
#[test]
#[ignore]
fn album_link() {
  let mut app = drive_app();
  app.playback.is_playing = false;
  let mut d = Driver::new("album_link", app);
  let answer = |d: &mut Driver, value: serde_json::Value| {
    let run = d.app.ui.album.run;
    d.send(Message::Ui(UiMessage::Reply(
      ReplyTag::AlbumTracks { run },
      Ok(value),
    )));
    d.advance(SETTLE);
    d.hover(NEUTRAL);
  };
  let paste = |d: &mut Driver| {
    d.send(Message::Ui(UiMessage::SearchInput(
      "https://www.deezer.com/fr/album/302127".to_string(),
    )));
    d.advance(SETTLE);
    d.hover(NEUTRAL);
    assert_eq!(d.app.screen, Screen::Album);
  };
  let tracks: Vec<serde_json::Value> = ["One More Time", "Aerodynamic", "Digital Love"]
    .iter()
    .enumerate()
    .map(|(at, title)| {
      serde_json::json!({ "no": at + 1, "id": format!("aaaaaaaaaa{at}"), "title": title,
        "artist": "Daft Punk", "duration": 240, "album": "Discovery", "platform": "youtube",
        "url": format!("https://www.youtube.com/watch?v=aaaaaaaaaa{at}") })
    })
    .collect();
  let found = serde_json::json!({ "success": true, "tracks": tracks, "album": {
    "id": "MPREb_7ltM34kr0mH", "title": "Discovery", "artist": "Daft Punk", "year": "2001", "cover": "" } });
  let absent = serde_json::json!({ "success": false, "notFound": true,
    "error": "This album is not on YouTube Music",
    "album": { "title": "Discovery", "artist": "Daft Punk" } });
  let dead = serde_json::json!({ "success": false, "notFound": true,
    "error": "This album link leads nowhere" });

  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      d.resize(size);
      let name = |step: &str| format!("{step}-{lang}-{}", size.height);
      paste(&mut d);
      d.snap(&name("loading"));
      answer(&mut d, found.clone());
      assert!(shows(&mut d, "Digital Love"));
      d.snap(&name("page"));
      paste(&mut d);
      answer(&mut d, absent.clone());
      let message = d.app.i18n.t("This album is not on YouTube Music");
      assert!(shows(&mut d, &message) && shows(&mut d, "Discovery"));
      assert!(!d.visible_names().iter().any(|(id, _)| id == "list-more"));
      d.snap(&name("absent"));
      paste(&mut d);
      answer(&mut d, dead.clone());
      let message = d.app.i18n.t("This album link leads nowhere");
      assert!(shows(&mut d, &message));
      assert!(!shows(&mut d, "Untitled album") && !shows(&mut d, "Unknown artist"));
      d.snap(&name("dead"));
    }
  }
}

/// Lines made up for the share card scenario: the second one is being sung.
const CARD_LRC: &str = "[00:10.00]First made-up line of the bench\n\
  [01:40.00]A second one, a little longer than the first\n\
  [01:50.00]The third line stays short\n\
  [02:00.00]Then a fourth line closes this little invented verse\n\
  [02:10.00]A fifth one waits for its turn";

/// A painted cover: an evening sky, a low sun and two hills.
fn painted_cover(side: u32) -> riff_app::images::Decoded {
  let mix = |a: [u8; 3], b: [u8; 3], t: f32| {
    let t = t.clamp(0.0, 1.0);
    [0, 1, 2].map(|i| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * t) as u8)
  };
  let image = image::RgbaImage::from_fn(side, side, |x, y| {
    let (u, v) = (x as f32 / side as f32, y as f32 / side as f32);
    let mut color = mix([46, 24, 92], [236, 104, 72], v * 1.4);
    if (u - 0.62).hypot(v - 0.52) < 0.17 {
      color = mix([255, 224, 150], [255, 140, 90], (v - 0.35) * 2.5);
    }
    if v > 0.66 + 0.09 * (u * 5.0).sin() {
      color = [92, 30, 74];
    }
    if v > 0.80 + 0.07 * (u * 8.0 + 2.0).cos() {
      color = [34, 14, 46];
    }
    image::Rgba([color[0], color[1], color[2], 255])
  });
  riff_app::images::Decoded {
    width: side,
    height: side,
    rgba: image.into_raw(),
  }
}

fn card_of(d: &Driver) -> riff_app::share_card::CardData {
  match &d.app.ui.modal {
    Some(riff_app::ui::Modal::ShareCard(window)) => window.card.clone(),
    other => panic!("no share window: {other:?}"),
  }
}

/// Writes the image the open window would copy, as `final-<name>.png`, and says how long it took.
fn final_image(d: &Driver, name: &str) {
  let started = std::time::Instant::now();
  let image = riff_app::share_card::render(card_of(d)).expect("card");
  let took = started.elapsed().as_millis();
  let path = d.dir().join(format!("final-{name}.png"));
  image.save(&path).expect("writing the card");
  println!("{} ({took} ms)", path.display());
  assert_eq!(image.dimensions(), (1600, 900));
}

/// The buttons of the window are on screen, whole, inside the window.
fn assert_buttons_in_sight(d: &mut Driver, size: Size, labels: [&str; 3]) {
  let texts = d.visible_texts();
  for label in labels {
    let found = texts.iter().rev().find(|(text, _)| text == label);
    let Some((_, bounds)) = found else {
      panic!("{label} is not on screen at {size:?}");
    };
    assert!(
      bounds.x >= 0.0
        && bounds.y >= 0.0
        && bounds.x + bounds.width <= size.width
        && bounds.y + bounds.height <= size.height,
      "{label} at {bounds:?} leaves {size:?}"
    );
  }
}

/// The narrowest column with every button of the lyrics header: none may be squeezed out.
fn assert_header_fits(d: &mut Driver) {
  let width = d.app.settings.visual.right_panel_width;
  d.app.settings.visual.right_panel_width = 240.0;
  d.app.settings.visual.tr_enabled = true;
  d.app.lyrics.translation_enabled = true;
  d.hover(Point::new(SIZE.width - 120.0, 90.0));
  d.advance(SETTLE);
  d.snap_crop(
    "panel-header-narrow",
    Rectangle::new(Point::new(1400.0, 0.0), Size::new(520.0, 260.0)),
  );
  for name in [
    "lyrics-edit",
    "lyrics-sync",
    "lyrics-translate",
    "lyrics-fullscreen",
    "lyrics-share",
    "side-close",
  ] {
    let (whole, visible) = d.whole_and_visible(name);
    let visible = visible.unwrap_or_default();
    assert!(
      whole.width >= 29.0 && (whole.width - visible.width).abs() < 0.5,
      "{name}: {whole:?}, visible {visible:?}"
    );
  }
  d.app.settings.visual.right_panel_width = width;
  d.app.settings.visual.tr_enabled = false;
  d.app.lyrics.translation_enabled = false;
  d.hover(Point::new(SIZE.width - 120.0, 90.0));
  d.advance(SETTLE);
}

#[test]
#[ignore]
fn share_card() {
  use riff_app::images::{ImageKey, full_size};
  use riff_app::share_card::window::{CardImage, Output, ShareMessage};
  let mut app = listened_app();
  let token = app.player.token;
  let playing = app.player.current.as_mut().expect("a playing track");
  playing.title = Some("Paper lanterns at dawn".to_string());
  playing.artist = Some("The Invented Band".to_string());
  let playing = playing.clone();
  app.player.queue[0] = playing.clone();
  app.update(Message::Ui(UiMessage::Reply(
    ReplyTag::Lyrics { token },
    Ok(serde_json::json!({ "success": true, "lyrics": CARD_LRC, "source": "LRCLIB" })),
  )));
  let cover = playing.thumbnail.clone().expect("a cover address");
  let key = ImageKey::new(&cover, full_size(560.0));
  let small = Size::new(1280.0, 720.0);
  let scaled = Size::new(853.0, 480.0);
  let mut d = Driver::new("share_card", app);

  d.click_id("bar-lyrics");
  d.advance(SETTLE);
  d.hover(Point::new(SIZE.width - 120.0, 90.0));
  d.advance(SETTLE);
  d.snap_crop(
    "panel-header",
    Rectangle::new(Point::new(1400.0, 0.0), Size::new(520.0, 260.0)),
  );
  assert_header_fits(&mut d);
  // The bench redraws its own covers at each capture: the painted one goes in just before the window opens.
  d.app.images.insert(key.clone(), painted_cover(560));
  d.click_id("lyrics-share");
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  d.snap_crop("window-1080", Rectangle::with_size(SIZE));
  assert_buttons_in_sight(&mut d, SIZE, ["Close", "Save image", "Copy image"]);
  final_image(&d, "two-lines");

  d.click_id("share-line-4");
  d.click_id("share-line-1");
  d.hover(NEUTRAL);
  d.snap_crop("four-lines-1080", Rectangle::with_size(SIZE));
  let kept = match card_of(&d).kind {
    riff_app::share_card::Kind::Track { lines, .. } => lines.len(),
    riff_app::share_card::Kind::Recap { .. } => 0,
  };
  assert_eq!(kept, 4);
  final_image(&d, "four-lines");

  d.click_id("share-line-0");
  d.hover(NEUTRAL);
  d.snap("one-line");
  final_image(&d, "one-line");

  d.click_id("share-no-lyrics");
  d.hover(NEUTRAL);
  d.snap("no-lyrics");
  final_image(&d, "no-lyrics");
  d.click_id("share-no-lyrics");
  d.click_id("share-line-1");
  d.click_id("share-line-2");

  d.resize(small);
  d.snap_crop("window-720", Rectangle::with_size(small));
  assert_buttons_in_sight(&mut d, small, ["Close", "Save image", "Copy image"]);
  d.resize(scaled);
  d.snap_crop("window-720-150", Rectangle::with_size(scaled));
  assert_buttons_in_sight(&mut d, scaled, ["Close", "Save image", "Copy image"]);
  d.resize(SIZE);

  d.take_effects();
  d.click_text("Copy image");
  let drawing = d
    .take_effects()
    .into_iter()
    .find_map(|effect| match effect {
      Effect::RenderCard(token, Output::Copy, data) => Some((token, data)),
      _ => None,
    });
  let (token, data) = drawing.expect("a drawing is asked");
  d.snap("copying");
  let image = CardImage(Arc::new(riff_app::share_card::render(*data).expect("card")));
  d.send(Message::Share(ShareMessage::Rendered(
    token,
    Output::Copy,
    Ok(image),
  )));
  assert!(
    d.take_effects()
      .iter()
      .any(|effect| matches!(effect, Effect::CopyCard(_)))
  );
  d.send(Message::Share(ShareMessage::Copied(Ok(()))));
  d.click_text("Close");
  assert_eq!(d.app.ui.modal, None);

  // Without a cover, by the track menu of a track that is not playing.
  let mut other = playing.clone();
  other.id = Some("bare".to_string());
  other.title = Some("A title with no picture to go with it".to_string());
  other.thumbnail = None;
  other.cover = None;
  d.send(Message::Ui(UiMessage::Track(
    Box::new(other),
    TrackCommand::ShareImage,
  )));
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  d.snap("no-cover");
  final_image(&d, "no-cover");
  d.escape();
  assert_eq!(d.app.ui.modal, None);

  // Scripts without capitals or spaces.
  d.app.images.insert(key.clone(), painted_cover(560));
  let token = d.app.lyrics.token;
  d.send(Message::Ui(UiMessage::Reply(
    ReplyTag::Lyrics { token },
    Ok(serde_json::json!({
      "success": true,
      "lyrics": "مرحبا، الجو جميل اليوم ونحن نمشي في الحديقة\nこんにちは、今日はとてもいい天気ですね。公園まで散歩しましょう",
    })),
  )));
  d.send(Message::Share(ShareMessage::Open));
  final_image(&d, "other-scripts");
  d.escape();

  d.send(Message::Navigate(Screen::History));
  d.click_text("Your listening");
  d.hover(NEUTRAL);
  d.snap("listening");
  d.app.images.insert(key.clone(), painted_cover(560));
  d.click_text("Create an image");
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  d.snap_crop("recap-window-1080", Rectangle::with_size(SIZE));
  final_image(&d, "recap");
  d.escape();
  d.click_text("Last month");
  d.click_text("Create an image");
  final_image(&d, "recap-empty");
  d.escape();

  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.click_text("Depuis le début");
  d.app.images.insert(key.clone(), painted_cover(560));
  d.click_text("Créer une image");
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  d.snap("recap-window-fr");
  final_image(&d, "recap-fr");
  d.escape();
  for size in [small, scaled] {
    d.resize(size);
    d.snap_crop("listening-header-fr", Rectangle::with_size(size));
    assert_buttons_in_sight(&mut d, size, ["Vos écoutes", "Créer une image", "Effacer"]);
  }
  d.resize(SIZE);
  d.app.images.insert(key, painted_cover(560));
  d.send(Message::Share(ShareMessage::Open));
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  d.snap("window-fr");
  d.resize(scaled);
  d.snap_crop("window-fr-150", Rectangle::with_size(scaled));
  assert_buttons_in_sight(
    &mut d,
    scaled,
    ["Fermer", "Enregistrer l'image", "Copier l'image"],
  );
}

/// "My files" with followed folders: the header, a reading under way, the greyed tracks and the menu.
#[test]
#[ignore]
fn followed_folders() {
  let root = if cfg!(windows) { "C:" } else { "" };
  let music = format!("{root}/home/me/Music");
  let folders = [
    music.clone(),
    format!("{root}/media/usb/Music"),
    format!("{root}/home/me/Podcasts"),
  ];
  let file = |folder: &str, title: &str| Track {
    id: Some(title.to_string()),
    title: Some(title.to_string()),
    artist: Some("The Sample Band".to_string()),
    album: Some("Field notes".to_string()),
    duration: Some(214.0),
    path: Some(format!("{folder}/{title}.mp3")),
    platform: Some("local".to_string()),
    ..Track::default()
  };
  let mut app = drive_app();
  app.data.local_files = vec![
    file(&music, "Kept at home"),
    file(&folders[1], "On the unplugged key"),
    file(&music, "Also at home"),
  ];
  app.data.local_folders = folders.to_vec();
  let mut d = Driver::new("followed_folders", app);
  d.send(Message::Navigate(Screen::Library));
  d.take_effects();
  d.send(Message::Ui(UiMessage::RefreshFolders(false)));
  assert!(
    d.take_effects()
      .iter()
      .any(|effect| matches!(effect, Effect::ScanFolders { .. }))
  );
  assert!(shows(&mut d, "Reading your files…"));
  both_sizes(&mut d, "reading");

  d.send(Message::Ui(UiMessage::FoldersRead {
    added: Vec::new(),
    changed: Vec::new(),
    missing: vec![format!("{}/On the unplugged key.mp3", folders[1])],
    truncated: false,
  }));
  assert!(!shows(&mut d, "Reading your files…"));
  assert_eq!(d.app.data.local_files.len(), 3);
  both_sizes(&mut d, "greyed");

  for (size, height) in [(SIZE, "1080"), (Size::new(1280.0, 720.0), "720")] {
    d.resize(size);
    // Every button of the header is on screen, side by side.
    for label in ["Play", "Folders", "Add files", "Add folder"] {
      let at = place(&mut d, label);
      assert!(at.x + at.width <= size.width, "{label} at {height}: {at:?}");
    }
    d.click_text("Folders");
    for label in ["Refresh", "Stop following “Podcasts”"] {
      assert!(shows(&mut d, label), "{label}");
    }
    assert!(shows(&mut d, &format!("Stop following “{}”", folders[1])));
    d.snap(&format!("menu-{height}"));
    d.escape();
    d.advance(SETTLE);
  }
  // French labels are the longest: the header still holds side by side.
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.resize(Size::new(1280.0, 720.0));
  let [play, folders_pill, files, folder] = [
    "Lecture",
    "Dossiers",
    "Ajouter des fichiers",
    "Ajouter un dossier",
  ]
  .map(|label| place(&mut d, label));
  assert!(
    play.x + play.width < folders_pill.x,
    "{play:?} {folders_pill:?}"
  );
  assert!(folders_pill.x + folders_pill.width < files.x);
  assert!(folder.x + folder.width <= 1280.0, "{folder:?}");
  d.snap("french-720");
  d.app.i18n = I18n::default().into();

  d.resize(SIZE);
  d.click_text("Folders");
  d.take_effects();
  d.click_text("Stop following “Podcasts”");
  assert_eq!(d.app.data.local_folders, folders[..2]);
  assert_eq!(d.app.data.local_files.len(), 3);
}

#[test]
#[ignore]
fn shortcuts_window() {
  let mut app = drive_app();
  app.settings.adv_open = true;
  app.i18n = I18n::load("fr", Path::new("absent")).into();
  let mut d = Driver::new("shortcuts_window", app);
  let question = |d: &mut Driver| {
    d.stroke(
      keyboard::Key::Character(",".into()),
      keyboard::Key::Character("?".into()),
      keyboard::Modifiers::SHIFT,
    );
  };
  for size in [SIZE, Size::new(1280.0, 720.0), Size::new(800.0, 600.0)] {
    d.resize(size);
    question(&mut d);
    assert_eq!(d.app.ui.modal, Some(riff_app::ui::Modal::Shortcuts));
    d.advance(SETTLE);
    d.snap(&format!("window-{}", size.height));
    // The whole card, "Close" included, stays inside the window.
    let close = place(&mut d, "Fermer");
    assert!(close.y + close.height <= size.height, "{close:?}");
    d.escape();
    assert_eq!(d.app.ui.modal, None);
  }
  d.resize(SIZE);
  open_settings(&mut d);
  d.send(Message::Settings(SettingsMessage::OpenCategory(
    Category::Advanced,
  )));
  d.advance(SETTLE);
  d.snap("settings-row");
  d.click_text("Voir tous les raccourcis");
  assert_eq!(d.app.ui.modal, Some(riff_app::ui::Modal::Shortcuts));
  d.advance(SETTLE);
  d.snap("over-settings");
}

fn tap(d: &mut Driver, name: key::Named, modifiers: keyboard::Modifiers) {
  let key = keyboard::Key::Named(name);
  d.stroke(key.clone(), key, modifiers);
}

fn hit(d: &mut Driver, name: key::Named) {
  tap(d, name, keyboard::Modifiers::empty());
}

fn letter(d: &mut Driver, text: &str, modifiers: keyboard::Modifiers) {
  let key = keyboard::Key::Character(text.into());
  d.stroke(key.clone(), key, modifiers);
}

/// Tab until the focused control holds the text `label`, the leftmost one if it shows twice.
fn tab_to(d: &mut Driver, label: &str) {
  for _ in 0..80 {
    hit(d, key::Named::Tab);
    let at = d
      .visible_texts()
      .into_iter()
      .filter(|(text, _)| text == label)
      .map(|(_, bounds)| bounds.center())
      .min_by(|a, b| a.x.total_cmp(&b.x));
    if d
      .focused_bounds()
      .zip(at)
      .is_some_and(|(focused, at)| focused.contains(at))
    {
      return;
    }
  }
  panic!("Tab never reached {label:?}");
}

fn ring(d: &Driver) -> Option<(ListId, usize)> {
  d.app
    .ui
    .row_focus
    .filter(|row| row.held)
    .map(|row| (row.list, row.index))
}

/// The ring is on row `index` of `list`, and that row is whole on screen.
#[track_caller]
fn ringed(d: &mut Driver, list: ListId, index: usize, page: &'static str) {
  assert_eq!(ring(d), Some((list, index)));
  assert!(
    d.row_on_screen(list, index, page),
    "row {index} of {list:?} off screen"
  );
}

fn many(count: usize) -> Vec<Track> {
  (0..count)
    .map(|n| Track {
      id: Some(format!("many-{n}")),
      title: Some(format!("Song number {n}")),
      artist: Some("M83".to_string()),
      duration: Some(200.0),
      platform: Some("ytmusic".to_string()),
      ..Track::default()
    })
    .collect()
}

/// Keyboard only: liked tracks, a playlist and its filter, the queue.
#[test]
#[ignore]
fn keyboard_lists() {
  let mut app = drive_app();
  app.i18n = I18n::load("fr", Path::new("absent")).into();
  app.data.favorites = many(10_000);
  let mut d = Driver::new("keyboard_lists", app);
  d.send(Message::Ui(UiMessage::FavoritesQuery(String::new())));
  let (list, page) = (ListId::Favorites, ListId::Favorites.scroll_id());

  tab_to(&mut d, "Titres aimés");
  hit(&mut d, key::Named::Enter);
  assert_eq!(d.app.screen, Screen::Liked);
  d.advance(SETTLE);
  assert_eq!(ring(&d), None);
  hit(&mut d, key::Named::ArrowDown);
  ringed(&mut d, list, 0, page);
  hit(&mut d, key::Named::End);
  ringed(&mut d, list, 9_999, page);
  hit(&mut d, key::Named::ArrowDown);
  ringed(&mut d, list, 9_999, page);
  d.advance(SETTLE);
  d.snap("end-of-10000");
  hit(&mut d, key::Named::Home);
  ringed(&mut d, list, 0, page);
  for row in 1..=50 {
    hit(&mut d, key::Named::ArrowDown);
    ringed(&mut d, list, row, page);
  }
  hit(&mut d, key::Named::PageDown);
  let paged = ring(&d).expect("ring").1;
  assert!(paged > 55, "{paged}");
  ringed(&mut d, list, paged, page);
  hit(&mut d, key::Named::PageUp);
  ringed(&mut d, list, 50, page);
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    d.resize(size);
    hit(&mut d, key::Named::ArrowDown);
    hit(&mut d, key::Named::ArrowUp);
    ringed(&mut d, list, 50, page);
    d.advance(SETTLE);
    d.snap(&format!("ring-middle-{}", size.height));
    letter(&mut d, "?", keyboard::Modifiers::SHIFT);
    d.advance(SETTLE);
    d.snap(&format!("shortcuts-{}", size.height));
    hit(&mut d, key::Named::Escape);
    d.send(Message::Ui(UiMessage::ModalClose));
  }
  d.resize(SIZE);
  hit(&mut d, key::Named::ArrowDown);
  let row = ring(&d).expect("ring").1;

  hit(&mut d, key::Named::Enter);
  assert_eq!(
    d.app.player.current,
    Some(d.app.data.favorites[row].clone())
  );
  let current = d.app.player.current.clone();
  hit(&mut d, key::Named::ArrowDown);
  let space = keyboard::Key::Named(key::Named::Space);
  let sent = d.stroke(space.clone(), space, keyboard::Modifiers::empty());
  assert!(
    matches!(sent, Some(Message::Player(PlayerMessage::TogglePlay))),
    "Space stays play and pause: {sent:?}"
  );
  assert_eq!(d.app.player.current, current, "and does not play the row");

  let (saved, row) = (d.focused_ordinal(), ring(&d));
  tap(&mut d, key::Named::F10, keyboard::Modifiers::SHIFT);
  assert!(d.app.menu.is_some(), "Shift+F10 opens the menu of the row");
  // What the app does of `Effect::FocusOverlay`, run by hand.
  d.send(Message::Ui(UiMessage::FocusSaved(saved)));
  d.focus_overlay();
  d.advance(SETTLE);
  d.snap("row-menu");
  assert_eq!(ring(&d), None, "the menu has the keyboard");
  hit(&mut d, key::Named::Escape);
  assert_eq!(ring(&d), row, "and gives it back to the same row");

  // Tab leaves the list at once, Shift+Tab comes back to the same row.
  hit(&mut d, key::Named::ArrowDown);
  let row = ring(&d).expect("ring").1;
  hit(&mut d, key::Named::Tab);
  assert_eq!(ring(&d), None);
  tap(&mut d, key::Named::Tab, keyboard::Modifiers::SHIFT);
  assert_eq!(ring(&d), Some((list, row)));

  // A playlist: Delete, Ctrl+Z, then its filter.
  let (list, page) = (ListId::Playlist, ListId::Playlist.scroll_id());
  tab_to(&mut d, "Night road");
  hit(&mut d, key::Named::Enter);
  assert_eq!(d.app.screen, Screen::PlaylistDetail);
  d.advance(SETTLE);
  let tracks = |d: &Driver| {
    d.app
      .data
      .playlist("pl-1")
      .expect("playlist")
      .tracks
      .clone()
  };
  let before = tracks(&d);
  // The playlist page keeps the offset of the liked tracks: Home rather than the first row on screen.
  hit(&mut d, key::Named::Home);
  hit(&mut d, key::Named::ArrowDown);
  ringed(&mut d, list, 1, page);
  hit(&mut d, key::Named::Delete);
  assert_eq!(tracks(&d).len(), before.len() - 1);
  ringed(&mut d, list, 1, page);
  d.advance(SETTLE);
  d.snap("removed-with-undo");
  letter(&mut d, "z", keyboard::Modifiers::COMMAND);
  assert_eq!(tracks(&d), before);
  hit(&mut d, key::Named::End);
  hit(&mut d, key::Named::Delete);
  ringed(&mut d, list, before.len() - 2, page);

  for _ in 0..80 {
    hit(&mut d, key::Named::Tab);
    let field = d.whole_and_visible("playlist-search").0;
    if d.focused_bounds() == Some(field) {
      break;
    }
  }
  let (before, playing) = (tracks(&d), d.app.playback.is_playing);
  let current = d.app.player.current.clone();
  for name in [key::Named::Delete, key::Named::Home, key::Named::End] {
    hit(&mut d, name);
  }
  for text in ["m", "h", "r", "p", "?"] {
    d.key(keyboard::Key::Character(text.into()), Some(text));
  }
  assert_eq!(tracks(&d), before);
  assert_eq!(d.app.player.current, current);
  assert_eq!(d.app.playback.is_playing, playing);
  assert!(!d.app.player.shuffle && !d.app.data.muted);
  assert_eq!(d.app.ui.modal, None);
  assert_eq!(d.app.ui.playlist_query, "mhrp?");
  // Down goes from the field into the list.
  for _ in 0..5 {
    hit(&mut d, key::Named::Backspace);
  }
  assert_eq!(d.app.ui.playlist_query, "");
  hit(&mut d, key::Named::ArrowDown);
  assert_eq!(ring(&d).map(|(list, _)| list), Some(list));

  // The queue of the right column.
  d.send(Message::Ui(UiMessage::Side(SidePanel::Next)));
  d.advance(SETTLE);
  for _ in 0..80 {
    hit(&mut d, key::Named::Tab);
    if ring(&d).map(|(list, _)| list) == Some(ListId::Queue) {
      break;
    }
  }
  let playing = d.app.player.index.expect("playing");
  ringed(&mut d, ListId::Queue, playing, ListId::Queue.scroll_id());
  hit(&mut d, key::Named::End);
  let last = d.app.player.queue.len() - 1;
  ringed(&mut d, ListId::Queue, last, ListId::Queue.scroll_id());
  hit(&mut d, key::Named::Delete);
  assert_eq!(d.app.player.queue.len(), last);
  ringed(&mut d, ListId::Queue, last - 1, ListId::Queue.scroll_id());
  d.advance(SETTLE);
  d.snap("queue");
}

/// The other pages with a list: an arrow enters it, End reaches its last row.
#[test]
#[ignore]
fn keyboard_other_lists() {
  let mut app = drive_app();
  app.data.history = many(200);
  app.data.local_files = many(200);
  let mut d = Driver::new("keyboard_other_lists", app);
  let enter = |d: &mut Driver, list: ListId, count: usize, page: &'static str| {
    d.advance(SETTLE);
    hit(d, key::Named::ArrowDown);
    ringed(d, list, 0, page);
    hit(d, key::Named::End);
    ringed(d, list, count - 1, page);
    d.advance(SETTLE);
    d.snap(&format!("{}-end", page));
    hit(d, key::Named::Home);
    ringed(d, list, 0, page);
  };

  d.send(Message::Navigate(Screen::History));
  enter(&mut d, ListId::History, 200, ListId::History.scroll_id());

  d.send(Message::Navigate(Screen::Library));
  d.send(Message::Ui(UiMessage::LocalQuery(String::new())));
  enter(&mut d, ListId::Local, 200, ListId::Local.scroll_id());

  d.send(Message::Navigate(Screen::Album));
  d.app.ui.album.tracks = many(120);
  d.app.ui.album.loading = false;
  enter(&mut d, ListId::Album, 120, "view-album");

  d.send(Message::Navigate(Screen::Artist));
  d.app.ui.artist.name = "M83".to_string();
  d.app.ui.artist.loading = false;
  d.app.ui.artist.tracks = many(5);
  enter(&mut d, ListId::Artist, 5, "page-artist");

  d.send(Message::Navigate(Screen::Listening));
  d.app.ui.listening.tracks = many(30);
  d.app.ui.listening.track_plays = vec![3; 30];
  enter(&mut d, ListId::Listening, 30, "view-listening");

  // The search: typed, Enter, Down, Enter plays. The card and the rows of the response, then "More songs".
  d.send(Message::Navigate(Screen::Home));
  letter(&mut d, "k", keyboard::Modifiers::COMMAND);
  for text in ["a", "b"] {
    d.key(keyboard::Key::Character(text.into()), Some(text));
  }
  hit(&mut d, key::Named::Enter);
  assert_eq!(d.app.screen, Screen::Search);
  let page = d.app.ui.search.page_mut(SearchFilter::All);
  page.asked = true;
  page.loading = false;
  page.tracks = many(60);
  page.head = 4;
  enter(&mut d, ListId::Search, 60, ListId::Search.scroll_id());
  for row in 1..=12 {
    hit(&mut d, key::Named::ArrowDown);
    ringed(&mut d, ListId::Search, row, ListId::Search.scroll_id());
  }
  hit(&mut d, key::Named::Enter);
  assert_eq!(
    d.app.player.current.as_ref().and_then(|t| t.id.as_deref()),
    Some("many-12")
  );
}

/// Left edge of the bar, `SIDEBAR` CSS pixels wide, at full resolution.
fn snap_bar(d: &mut Driver, name: &str, height: f32) {
  let width = riff_app::theme::tokens::css(d.app.data.sidebar_width as f32) + 40.0;
  d.snap_crop(
    name,
    Rectangle::new(Point::ORIGIN, Size::new(width, height)),
  );
}

/// Center of the first text `label`: the sidebar comes first in the tree.
fn first_text(d: &mut Driver, label: &str) -> Point {
  d.visible_texts()
    .into_iter()
    .find(|(content, _)| content == label)
    .unwrap_or_else(|| panic!("no visible text {label:?}"))
    .1
    .center()
}

/// Drags the row `label` to `to`. The bench runs no subscription: its messages are sent by hand.
fn drag_playlist(d: &mut Driver, label: &str, to: Point) {
  let from = first_text(d, label);
  let moved = |d: &mut Driver, at| {
    d.send(Message::Ui(UiMessage::Folder(FolderMessage::DragMoved(at))));
  };
  d.hover(from);
  d.press();
  moved(d, from);
  d.hover(to);
  moved(d, to);
}

fn drop_playlist(d: &mut Driver) {
  d.release();
  d.send(Message::Ui(UiMessage::Folder(FolderMessage::DragEnd)));
}

#[test]
#[ignore]
fn playlist_folders() {
  let mut app = drive_app();
  app.i18n = I18n::load("fr", Path::new("absent")).into();
  app.data.playlists.push(Playlist {
    id: Some("pl-3".into()),
    name: Some("夜のドライブで何度も繰り返し聴きたくなる曲を集めた長いプレイリスト".into()),
    ..Playlist::default()
  });
  let mut d = Driver::new("playlist_folders", app);

  // Created from the menu of a playlist: the window holds the field only, focused.
  d.right_click_text("Night road");
  d.snap("menu");
  d.click_text("Déplacer vers un dossier");
  d.focus_overlay();
  for letter in ["S", "o", "i", "r"] {
    d.key(keyboard::Key::Character(letter.into()), Some(letter));
  }
  d.snap("window-empty");
  d.key(keyboard::Key::Named(key::Named::Enter), None);
  assert_eq!(d.app.data.sidebar_folders[0].name, "Soir");
  assert_eq!(d.app.data.folder_of("pl-1"), Some(0));
  assert!(d.app.ui.modal.is_none());
  d.advance(SETTLE);
  d.leave();
  d.snap("filed");

  // The second one is dragged on the folder: ringed while held, filed on release, never opened.
  let folder = first_text(&mut d, "Soir");
  let screen = d.app.screen;
  drag_playlist(&mut d, "Concentration", folder);
  snap_bar(&mut d, "dragging", 1080.0);
  drop_playlist(&mut d);
  assert_eq!(d.app.data.folder_of("pl-2"), Some(0));
  assert_eq!(d.app.screen, screen, "a drag opens nothing");
  assert!(d.app.ui.playlist_drag.is_none());

  // A press that barely moves stays a click.
  let third = d.app.data.playlists[2].name.clone().unwrap_or_default();
  let row = d
    .visible_texts()
    .into_iter()
    .find(|(content, _)| content.starts_with('夜'))
    .expect("the long name, cut")
    .1
    .center();
  d.hover(row);
  d.press();
  d.send(Message::Ui(UiMessage::Folder(FolderMessage::DragMoved(
    row,
  ))));
  drop_playlist(&mut d);
  assert_eq!(d.app.ui.playlist_id.as_deref(), Some("pl-3"), "{third}");
  assert_eq!(d.app.data.folder_of("pl-3"), None);

  // Closed and opened again with a click.
  d.click_text("Soir");
  assert!(!d.app.data.sidebar_folders[0].open);
  assert!(
    d.visible_texts()
      .iter()
      .all(|(text, _)| text != "Night road")
  );
  d.leave();
  d.snap("closed");
  d.click_text("Soir");
  assert!(d.app.data.sidebar_folders[0].open);

  // The window with a folder to pick, and a long name in the narrowest bar.
  d.app.data.sidebar_width = 256;
  d.app.data.create_folder(
    "とても長いフォルダの名前をここに書いて幅が足りなくなるまで続ける",
    1,
    1,
  );
  d.right_click_text("Soir");
  d.snap("folder-menu");
  d.escape();
  for height in [1080.0, 720.0] {
    d.resize(Size::new(height * 16.0 / 9.0, height));
    d.advance(SETTLE);
    d.leave();
    d.snap(&format!("narrow-{height}"));
    snap_bar(&mut d, &format!("narrow-crop-{height}"), height);
  }
  d.send(Message::Ui(UiMessage::Folder(FolderMessage::ChooseFor(
    "pl-1".into(),
  ))));
  d.advance(SETTLE);
  d.snap("window-720");
  d.click_text("Annuler");

  // Deleted without a question, the playlists back at the root; the toast gives it back.
  d.right_click_text("Soir");
  d.click_text("Supprimer le dossier");
  assert_eq!(d.app.data.sidebar_folders.len(), 1);
  assert_eq!(d.app.data.folder_of("pl-1"), None);
  assert_eq!(d.app.data.playlists.len(), 3);
  d.advance(SETTLE);
  d.snap("deleted");
  d.click_id("toast-undo");
  assert_eq!(d.app.data.folder_of("pl-1"), Some(0));
  assert_eq!(d.app.data.folder_of("pl-2"), Some(0));

  // Collapsed to icons: the same entries with and without folders.
  d.app.data.sidebar_width = 84;
  d.advance(SETTLE);
  let with: Vec<String> = d
    .visible_names()
    .into_iter()
    .map(|(name, _)| name)
    .collect();
  d.snap("collapsed");
  d.app.data.sidebar_folders.clear();
  let without: Vec<String> = d
    .visible_names()
    .into_iter()
    .map(|(name, _)| name)
    .collect();
  assert_eq!(with, without);
}

fn offline_jobs(d: &mut Driver) -> Vec<SaveJob> {
  d.take_effects()
    .into_iter()
    .filter_map(|effect| match effect {
      Effect::OfflineSave(job) => Some(*job),
      _ => None,
    })
    .collect()
}

fn offline_reply(d: &mut Driver, job: &SaveJob, result: Result<(), SaveError>) {
  let result = result.map(|()| Done {
    saved: Saved {
      file: format!("{}.m4a", riff_app::offline::stem_of(&job.key)),
      bytes: 3_800_000,
      cover: None,
    },
    loudness: None,
    // Not paced: the next one starts at once.
    local: true,
  });
  d.send(Message::Offline(OfflineMessage::Done(job.ticket, result)));
}

/// The header of the list, at full resolution: the button is small.
fn offline_header(d: &mut Driver, name: &str) {
  let sizes = [
    (SIZE, "1080"),
    (Size::new(1280.0, 720.0), "720"),
    // Smallest window.
    (Size::new(800.0, 540.0), "540"),
  ];
  for (size, height) in sizes {
    d.resize(size);
    d.snap(&format!("{name}-{height}"));
    let top = Rectangle::new(Point::ORIGIN, Size::new(size.width, 440.0));
    d.snap_crop(&format!("{name}-{height}-header"), top);
  }
  d.resize(SIZE);
}

#[test]
#[ignore]
fn offline_playlist() {
  let mut app = drive_app();
  app.i18n = std::sync::Arc::new(I18n::load("fr", Path::new("absent")));
  let mut d = Driver::new("offline_playlist", app);
  d.send(Message::Offline(OfflineMessage::Checked(Vec::new())));
  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  d.take_effects();
  assert!(shows(&mut d, "Disponible hors ligne"));
  offline_header(&mut d, "off");

  d.click_id("list-offline");
  assert_eq!(d.app.data.offline_lists, ["pl:pl-1"]);
  let mut jobs = offline_jobs(&mut d);
  for _ in 0..2 {
    let job = jobs.pop().expect("a save");
    offline_reply(&mut d, &job, Ok(()));
    jobs = offline_jobs(&mut d);
  }
  let third = jobs.pop().expect("a third save");
  assert!(shows(&mut d, "Enregistrement : 2 sur 14"));
  // The fourth track cannot be saved.
  let platform = d.app.data.platform.clone();
  let tracks = d.app.data.playlists[0].tracks.clone();
  let gone = Missed {
    reason: Reason::Gone,
    at: riff_core::util::now_millis(),
  };
  let missed = riff_app::offline::key_of(&tracks[3], &platform);
  d.app.offline.index.missed.insert(missed, gone);
  d.send(Message::Offline(OfflineMessage::Wake(0)));
  offline_header(&mut d, "saving");

  offline_reply(&mut d, &third, Err(SaveError::Refused));
  assert!(offline_jobs(&mut d).is_empty());
  offline_header(&mut d, "paused");

  for track in tracks.iter().filter(|track| track != &&tracks[3]) {
    let key = riff_app::offline::key_of(track, &platform);
    let file = format!("{}.m4a", riff_app::offline::stem_of(&key));
    let saved = Saved {
      file,
      bytes: 3_800_000,
      cover: None,
    };
    d.app.offline.index.tracks.insert(key, saved);
  }
  d.send(Message::Offline(OfflineMessage::Wake(0)));
  assert!(shows(&mut d, "13 sur 14 enregistrés"));
  offline_header(&mut d, "missing");
  let title = place(&mut d, &tracks[3].title.clone().unwrap_or_default());
  let duration = d
    .visible_texts()
    .into_iter()
    .find(|(text, at)| text.contains(':') && (at.center_y() - title.center_y()).abs() < 30.0)
    .expect("the duration of the row")
    .1;
  d.hover(Point::new(duration.x - 20.0, duration.center_y()));
  d.advance(SETTLE);
  d.snap("reason");
  d.leave();

  d.app.offline.index.missed.clear();
  let key = riff_app::offline::key_of(&tracks[3], &platform);
  let file = format!("{}.m4a", riff_app::offline::stem_of(&key));
  let saved = Saved {
    file,
    bytes: 3_800_000,
    cover: None,
  };
  d.app.offline.index.tracks.insert(key, saved);
  d.send(Message::Offline(OfflineMessage::Wake(0)));
  offline_header(&mut d, "saved");

  // Settings, storage: what is kept and how to remove it.
  open_settings(&mut d);
  d.send(Message::Settings(SettingsMessage::OpenCategory(
    Category::Storage,
  )));
  d.advance(SETTLE);
  assert!(shows(&mut d, "14 titres \u{2022} 50.7 MB"));
  d.snap("storage-1080");
  d.resize(Size::new(1280.0, 720.0));
  d.snap("storage-720");
  d.resize(SIZE);
  d.click_text("Tout retirer");
  d.snap("storage-confirm");
  d.click_text("Annuler");
  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));

  // The menu of the list, and a list that only shares some tracks.
  d.click_id("list-more");
  d.snap("menu");
  d.escape();
  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-2".to_string())));
  offline_header(&mut d, "shared");
  d.send(Message::Navigate(Screen::Liked));
  offline_header(&mut d, "liked");

  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  d.take_effects();
  d.click_id("list-offline");
  d.snap("confirm");
  d.click_text("Retirer");
  assert!(d.app.data.offline_lists.is_empty());
  let erased = d
    .take_effects()
    .into_iter()
    .any(|effect| matches!(effect, Effect::OfflineErase(..)));
  assert!(erased, "the files are erased");
}

/// The bench library with listens: the first eight liked tracks were played three times.
fn smart_app() -> riff_app::app::App {
  let mut app = drive_app();
  app.playback.is_playing = false;
  for n in 0..8 {
    let track = &app.data.favorites[n];
    let stat = Stat {
      id: track.id.clone().unwrap_or_default(),
      title: track.title.clone().unwrap_or_default(),
      platform: "ytmusic".to_string(),
      plays: 3,
      last: 1,
      ..Stat::default()
    };
    app.stats.tracks.insert(track.canonical_id("ytmusic"), stat);
  }
  app
}

fn matches_of(d: &Driver) -> usize {
  match &d.app.ui.modal {
    Some(Modal::Rules(draft)) => draft.matches,
    other => panic!("the editor, not {other:?}"),
  }
}

fn type_in(d: &mut Driver, text: &str) {
  for c in text.chars() {
    let typed = c.to_string();
    d.key(
      keyboard::Key::Character(typed.as_str().into()),
      Some(&typed),
    );
  }
}

/// Smart playlists: created from the page, counted live, saved, played, edited, converted.
#[test]
#[ignore]
fn smart_playlists() {
  for lang in ["en", "fr"] {
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      smart_playlist_run(lang, size);
    }
  }
}

fn smart_playlist_run(lang: &str, size: Size) {
  let mut app = smart_app();
  app.i18n = Arc::new(I18n::load(lang, Path::new("absent")));
  let mut d = Driver::new(&format!("smart_{lang}_{}", size.height), app);
  d.resize(size);
  let shot = |d: &mut Driver, name: &str| {
    d.leave();
    d.advance(SETTLE);
    d.snap_crop(name, Rectangle::with_size(size));
  };
  // The footer stays whole inside the window, however many lines there are.
  let footer_shown = |d: &mut Driver| {
    let (whole, visible) = d.whole_and_visible("rules-save");
    let cut = whole.height - visible.expect("on screen").height;
    assert!(cut < 0.5, "{cut}");
    assert!(whole.y + whole.height <= size.height, "{whole:?}");
  };

  d.click_id("sidebar-new-playlist");
  shot(&mut d, "create");
  d.click_id("create-smart");
  assert!(matches!(d.app.ui.modal, Some(Modal::Rules(_))));
  d.escape();

  d.send(Message::Navigate(Screen::Playlists));
  shot(&mut d, "playlists");
  d.click_id("playlists-smart");
  d.focus_overlay();
  assert_eq!(matches_of(&d), 24);
  shot(&mut d, "new");
  d.click_id("rules-preset-1");
  shot(&mut d, "preset");
  for _ in 0..25 {
    d.send(Message::Ui(UiMessage::Rules(RulesMessage::Add)));
  }
  footer_shown(&mut d);
  shot(&mut d, "new-twenty-rules");
  d.click_id("rules-cancel");
  d.click_id("playlists-smart");
  d.focus_overlay();
  type_in(&mut d, "Rarely played");
  d.click_id("rules-add");
  d.click_id("rules-kind-1");
  d.pick("rules-kind-1", 7, Kind::ALL.len());
  assert_eq!(matches_of(&d), 24, "a line without value is ignored");
  d.click_id("rules-value-1");
  type_in(&mut d, "2x");
  assert_eq!(matches_of(&d), 16);
  shot(&mut d, "two-rules");
  d.click_id("rules-kind-0");
  shot(&mut d, "kinds");
  d.click_id("rules-kind-0");
  d.click_id("rules-sort");
  d.pick("rules-sort", 5, RuleSort::ALL.len());
  d.click_id("rules-limit");
  type_in(&mut d, "12");
  assert_eq!(matches_of(&d), 12);
  d.click_id("rules-match");
  d.pick("rules-match", 1, 2);
  assert_eq!(matches_of(&d), 12);
  d.click_id("rules-match");
  d.pick("rules-match", 0, 2);
  footer_shown(&mut d);
  shot(&mut d, "filled");
  d.click_id("rules-save");
  assert!(d.app.ui.modal.is_none());
  let id = d.app.ui.playlist_id.clone().expect("its page");
  assert!(d.app.data.is_smart(&id));
  assert_eq!(d.app.list_len(ListId::Playlist), 12);
  shot(&mut d, "page");

  d.click_id("list-more");
  shot(&mut d, "menu");
  d.escape();

  d.click_id("playlist-edit-rules");
  shot(&mut d, "edit");
  d.click_id("rules-remove-1");
  assert_eq!(matches_of(&d), 12);
  for _ in 0..25 {
    d.send(Message::Ui(UiMessage::Rules(RulesMessage::Add)));
  }
  footer_shown(&mut d);
  shot(&mut d, "twenty-rules");
  d.click_id("rules-cancel");
  assert_eq!(d.app.list_len(ListId::Playlist), 12);

  d.click_id("list-more");
  let convert = d.app.i18n.t("Convert to a normal playlist");
  d.click_text(&convert);
  assert!(!d.app.data.is_smart(&id));
  shot(&mut d, "converted");
  d.click_id("toast-undo");
  assert!(d.app.data.is_smart(&id));

  // Nothing matches, then a rule of a newer version.
  let rules = |conditions| Rules {
    conditions,
    ..Rules::default()
  };
  let playlist = d.app.data.playlist_mut(&id).expect("kept");
  playlist.rules = Some(rules(vec![Condition::Number(Kind::LongerThan, 60)]));
  d.send(Message::Ui(UiMessage::OpenPlaylist(id.clone())));
  shot(&mut d, "empty");
  let playlist = d.app.data.playlist_mut(&id).expect("kept");
  playlist.rules = Some(rules(vec![
    Condition::Flag(Kind::Liked),
    Condition::Text(Kind::ArtistNotContains, "nobody".into()),
    Condition::Unknown(serde_json::json!({ "kind": "mood-is" })),
  ]));
  d.send(Message::Ui(UiMessage::OpenPlaylist(id.clone())));
  shot(&mut d, "newer");
  d.click_id("playlist-edit-rules");
  assert_eq!(matches_of(&d), 0);
  shot(&mut d, "newer-edit");
  d.click_id("rules-remove-2");
  assert_eq!(matches_of(&d), 24);
}

/// The page of a blind test at both sizes, in the language of the app.
fn blind_snaps(d: &mut Driver, step: &str, lang: &str) {
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    d.resize(size);
    d.advance(SETTLE);
    d.leave();
    d.snap_crop(
      &format!("{step}-{lang}-{}", size.height),
      Rectangle::with_size(size),
    );
  }
  d.resize(SIZE);
  d.advance(SETTLE);
}

/// What the effects of a new extract would answer: the video, then the engine. Gives where the extract begins.
fn blind_sound(d: &mut Driver) -> Duration {
  let mut effects = d.take_effects();
  let lookup = effects.iter().find_map(|effect| match effect {
    Effect::BlindLookup { game, index, .. } => Some((*game, *index)),
    _ => None,
  });
  if let Some((game, index)) = lookup {
    d.send(Message::BlindTest(BlindMessage::Found {
      game,
      index,
      video: Some("abcdefghijk".to_string()),
    }));
    effects = d.take_effects();
  }
  let start = effects
    .iter()
    .find_map(|effect| match effect {
      Effect::ResolveTrack { start, .. } => Some(*start),
      _ => None,
    })
    .expect("an extract to resolve");
  d.send(Message::Audio(AudioEvent::Loaded {
    duration: Some(Duration::from_secs(240)),
    sample_rate: 48_000,
  }));
  start
}

/// Heard `seconds` into the extract that begins at `start`.
fn blind_heard(d: &mut Driver, start: Duration, seconds: f64) {
  d.send(Message::Audio(AudioEvent::Position(
    start + Duration::from_secs_f64(seconds),
  )));
}

#[test]
#[ignore]
fn blind_test() {
  let mut d = Driver::new("blind_test", drive_app());
  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
    d.advance(SETTLE);
    blind_snaps(&mut d, "00-playlist", lang);
    d.send(Message::Navigate(Screen::Liked));
    d.advance(SETTLE);
    blind_snaps(&mut d, "01-liked", lang);
    d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
    d.advance(SETTLE);
    d.take_effects();
    let label = d.app.i18n.t("Blind test");
    d.click_text(&label);
    assert_eq!(d.app.screen, Screen::BlindTest);
    d.advance(SETTLE);
    blind_snaps(&mut d, "02-loading", lang);
    let mut start = blind_sound(&mut d);
    blind_heard(&mut d, start, 0.0);
    blind_heard(&mut d, start, 3.5);
    blind_snaps(&mut d, "03-playing", lang);
    d.click_id("blind-answer-1");
    let cover = d.app.blind.as_ref().and_then(|game| game.cover.clone());
    if let Some(url) = cover {
      d.send(Message::ImageLoaded(
        ImageKey::new(&url, SIZE_CARD),
        Ok(Arc::new(painted_cover(320))),
      ));
    }
    d.advance(SETTLE);
    blind_snaps(&mut d, "04-reveal", lang);
    let total = d.app.blind.as_ref().map_or(0, |game| game.total());
    blind_heard(&mut d, start, 14.0);
    for round in 1..total {
      start = blind_sound(&mut d);
      blind_heard(&mut d, start, 0.0);
      blind_heard(&mut d, start, 2.0);
      // One answered, one left to run out.
      if round % 3 != 0 {
        d.click_id(["blind-answer-0", "blind-answer-1", "blind-answer-2"][round % 3]);
      }
      blind_heard(&mut d, start, 10.0);
      blind_heard(&mut d, start, 14.0);
    }
    assert!(!d.app.blind_active());
    d.advance(SETTLE);
    blind_snaps(&mut d, "05-finished", lang);
    let close = d.app.i18n.t("Close");
    d.click_text(&close);
    assert!(d.app.blind.is_none());
    d.take_effects();
  }
}

#[test]
#[ignore]
fn blind_test_jam() {
  let mut d = Driver::new("blind_test_jam", drive_app());
  let event = |d: &mut Driver, event: JamEvent| {
    d.send(Message::Jam(JamMessage::Event(1, Box::new(event))));
  };
  d.send(Message::Jam(JamMessage::Start));
  event(
    &mut d,
    JamEvent::Participants(
      [(0, "Lea"), (1, "Ana"), (2, "Maximilienne de la Tour")]
        .map(|(id, name)| Participant {
          id,
          name: name.to_string(),
          host: id == 0,
          blind: true,
        })
        .to_vec(),
    ),
  );
  event(
    &mut d,
    JamEvent::Hosting {
      ticket: "riffjam-test".to_string(),
    },
  );
  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
    d.advance(SETTLE);
    d.take_effects();
    let label = d.app.i18n.t("Blind test");
    d.click_text(&label);
    assert_eq!(d.app.screen, Screen::BlindTest);
    let mut start = blind_sound(&mut d);
    blind_heard(&mut d, start, 0.0);
    blind_heard(&mut d, start, 3.0);
    d.click_id("blind-answer-0");
    let guest = |d: &mut Driver, from, choice, ms| {
      let n = d.app.blind.as_ref().map_or(0, |game| game.round as u32 + 1);
      event(
        d,
        JamEvent::GuestAnswer {
          from,
          n,
          choice,
          ms,
        },
      );
    };
    guest(&mut d, 1, 0, 2_000);
    blind_snaps(&mut d, "00-waiting", lang);
    guest(&mut d, 2, 1, 6_000);
    blind_snaps(&mut d, "01-reveal", lang);
    let total = d.app.blind.as_ref().map_or(0, |game| game.total());
    blind_heard(&mut d, start, 14.0);
    for round in 1..total {
      start = blind_sound(&mut d);
      blind_heard(&mut d, start, 0.0);
      blind_heard(&mut d, start, 2.0);
      let choice = u32::try_from(round % 4).unwrap_or(0);
      d.click_id(
        [
          "blind-answer-0",
          "blind-answer-1",
          "blind-answer-2",
          "blind-answer-3",
        ][round % 4],
      );
      guest(&mut d, 1, choice, 3_000);
      guest(&mut d, 2, 1, 4_000);
      // Everyone answered: revealed at once, the next one four seconds later.
      blind_heard(&mut d, start, 7.0);
    }
    assert!(!d.app.blind_active());
    d.advance(SETTLE);
    blind_snaps(&mut d, "02-finished", lang);
    let close = d.app.i18n.t("Close");
    d.click_text(&close);
    d.take_effects();
  }
}

/// Where the first text `label` on screen is, `None` when it is scrolled away.
fn top_of(d: &mut Driver, label: &str) -> Option<f32> {
  d.visible_texts()
    .into_iter()
    .find(|(text, _)| text == label)
    .map(|(_, bounds)| bounds.y)
}

/// An artist or an album opened from a scrolled page of the same kind starts at its top.
#[test]
#[ignore]
fn reopened_pages_start_at_top() {
  let mut d = Driver::new("reopened_pages_start_at_top", drive_app());
  let open_artist = |d: &mut Driver, name: &str| {
    d.send(Message::Ui(UiMessage::OpenArtist(name.to_string())));
    let run = d.app.ui.artist.run;
    let mut page = recorded::artist();
    page["artist"]["name"] = serde_json::json!(name);
    d.send(Message::Ui(UiMessage::Reply(
      ReplyTag::Artist { run },
      Ok(page),
    )));
    d.advance(SETTLE);
  };
  open_artist(&mut d, "Zeta One");
  let top = top_of(&mut d, "Zeta One").expect("the name of the first artist");
  d.scroll_page("page-artist", 900.0);
  assert_ne!(top_of(&mut d, "Zeta One"), Some(top), "the page scrolled");
  open_artist(&mut d, "Zeta Two");
  d.snap("second-artist");
  assert_eq!(top_of(&mut d, "Zeta Two"), Some(top), "artist page");

  let open_album = |d: &mut Driver, title: &str| {
    let album = SavedAlbum {
      id: Some(title.to_string()),
      title: Some(title.to_string()),
      ..saved_album()
    };
    d.send(Message::Ui(UiMessage::OpenAlbum(Box::new(album))));
    let run = d.app.ui.album.run;
    let tracks: Vec<serde_json::Value> = (1..=60)
      .map(|rank| serde_json::json!({ "id": format!("{title}-{rank}"), "title": format!("Row {rank}") }))
      .collect();
    d.send(Message::Ui(UiMessage::Reply(
      ReplyTag::AlbumTracks { run },
      Ok(serde_json::json!({ "success": true, "tracks": tracks })),
    )));
    d.advance(SETTLE);
  };
  open_album(&mut d, "Album One");
  let top = top_of(&mut d, "Row 1").expect("the first track of the first album");
  d.scroll_page("view-album", 900.0);
  assert_ne!(top_of(&mut d, "Row 1"), Some(top), "the page scrolled");
  open_album(&mut d, "Album Two");
  d.snap("second-album");
  assert_eq!(top_of(&mut d, "Row 1"), Some(top), "album page");

  // A long album: the list scrolls, the arrow, the cover and the buttons stay, in every window.
  for (width, height) in [
    (1920.0, 1080.0),
    (1280.0, 720.0),
    (1000.0, 700.0),
    (800.0, 540.0),
  ] {
    d.resize(Size::new(width, height));
    d.scroll_page("view-album", 0.0);
    d.advance(SETTLE);
    let wide = width > 1100.0;
    let stay: &[&'static str] = if wide {
      &["album-back", "album-save", "list-more"]
    } else {
      &["album-back"]
    };
    let before: Vec<Rectangle> = stay.iter().map(|name| d.bounds(name)).collect();
    d.snap(&format!("album-top-{width}"));
    if wide {
      // The heart is on a line of the buttons, not under them.
      assert_eq!(before[1].center_y(), before[2].center_y(), "{width}");
      // The wheel over the title scrolls the list too, once the column has nothing left to show.
      let title = Point::new(before[1].x, before[1].y - 60.0);
      for _ in 0..10 {
        d.wheel(title, -4.0);
      }
      assert!(top_of(&mut d, "Row 1").is_none(), "{width}: wheel");
      d.scroll_page("view-album", 0.0);
      for _ in 0..10 {
        d.wheel(title, 4.0);
      }
    }
    d.scroll_page("view-album", 1500.0);
    d.advance(SETTLE);
    assert!(top_of(&mut d, "Row 1").is_none(), "{width}: scrolled");
    let after: Vec<Rectangle> = stay.iter().map(|name| d.bounds(name)).collect();
    assert_eq!(after, before, "{width}");
    d.snap(&format!("album-scrolled-{width}"));
  }
  d.click_id("album-back");
  assert_ne!(d.app.screen, Screen::Album);
}

/// The names the data holds in place of a missing title or artist are French on every screen that shows them.
#[test]
#[ignore]
fn placeholder_names_in_french() {
  let mut app = drive_app();
  app.i18n = Arc::new(I18n::load("fr", Path::new("absent")));
  let unnamed = Track {
    title: Some("Untitled track".to_string()),
    artist: Some("Unknown Artist".to_string()),
    album: Some("Attic".to_string()),
    ..app.player.current.clone().expect("a track")
  };
  app.player.current = Some(unnamed.clone());
  app.player.queue = vec![unnamed.clone(), unnamed.clone()];
  app.data.favorites = vec![unnamed.clone()];
  app.data.history = vec![unnamed.clone()];
  let mut d = Driver::new("placeholder_names_in_french", app);
  let check = |d: &mut Driver, step: &str| {
    d.advance(SETTLE);
    d.snap(step);
    let texts: Vec<String> = d
      .visible_texts()
      .into_iter()
      .map(|(text, _)| text)
      .collect();
    let raw: Vec<&String> = texts
      .iter()
      .filter(|text| text.contains("Unknown") || text.contains("Untitled"))
      .collect();
    assert!(raw.is_empty(), "{step}: {raw:?}");
    let shown = |name: &str| texts.iter().any(|text| text.contains(name));
    assert!(shown("Artiste inconnu"), "{step}: {texts:?}");
    assert!(shown("Morceau sans titre"), "{step}: {texts:?}");
  };
  check(&mut d, "home");
  d.send(Message::Navigate(Screen::Liked));
  check(&mut d, "liked");
  d.send(Message::Navigate(Screen::History));
  check(&mut d, "history");
  d.click_id("bar-queue");
  check(&mut d, "queue");
  d.click_id("bar-queue");
  d.click_text("Morceau sans titre");
  check(&mut d, "expanded");
}

/// Spotify history files then a Takeout history: the summary and the device question, in both languages.
#[test]
#[ignore]
fn past_listens() {
  use riff_core::import_files::{ExportSource, read_files};
  use riff_core::services::takeout::Listened;
  let file = std::env::temp_dir().join(format!("riff-drive-past-{}.json", std::process::id()));
  let row = |day: u32, title: &str| {
    format!(
      r#"{{"endTime":"2026-11-{day:02} 10:00","artistName":"Nova","trackName":"{title}","msPlayed":180000}}"#
    )
  };
  let rows = [row(3, "Aube"), row(9, "Brume"), row(21, "Aube")].join(",");
  std::fs::write(&file, format!("[{rows}]")).expect("the invented history");
  let read = read_files(ExportSource::Spotify, std::slice::from_ref(&file));
  std::fs::remove_file(&file).expect("removed");
  assert_eq!(read.played.len(), 3);

  let mut d = Driver::new("past_listens", drive_app());
  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    let kind = ImportKind::Spotify;
    d.send(Message::Manage(ManageMessage::OpenImport(kind)));
    d.send(Message::Manage(ManageMessage::ImportMode(ImportMode::File)));
    d.advance(SETTLE);
    both_sizes(&mut d, &format!("{lang}-spotify-empty"));
    d.send(Message::Manage(ManageMessage::ImportFilesRead(Some(
      Box::new(read.clone()),
    ))));
    d.advance(SETTLE);
    d.leave();
    both_sizes(&mut d, &format!("{lang}-spotify-asked"));
    d.click_id("listens-phone");
    assert!(!d.app.ui.manage.import.unanswered(), "{lang}");
    d.advance(SETTLE);
    d.leave();
    both_sizes(&mut d, &format!("{lang}-spotify-answered"));
    d.send(Message::Ui(UiMessage::ModalClose));

    let listened: Vec<Listened> = (0..2_600)
      .map(|n| Listened {
        id: format!("{n:011}"),
        plays: 1,
        first: 1_790_000_000_000,
        last: 1_790_000_000_000,
        times: vec![1_790_000_000_000],
      })
      .collect();
    let name = |song: &Listened| (song.id.clone(), ("Aube".to_string(), "Nova".to_string()));
    let names = listened.iter().map(name).collect();
    let songs = riff_app::ytm_sync::TakeoutSongs::named_by_file(listened, names);
    d.send(Message::Manage(ManageMessage::TakeoutRead(Some(Ok(
      Box::new(songs),
    )))));
    assert_eq!(d.app.ui.modal, Some(Modal::ListenDevice), "{lang}");
    d.advance(SETTLE);
    d.leave();
    both_sizes(&mut d, &format!("{lang}-takeout"));
    d.click_id("listens-computer");
    assert_eq!(d.app.ui.modal, None, "{lang}");
    d.take_effects();
  }
}

/// Plays the tasks of the recommendation engine, reading in the folder of the scenario.
fn run_engine(d: &mut Driver) -> Vec<Effect> {
  let mut others = Vec::new();
  loop {
    let mut jobs = Vec::new();
    for effect in d.take_effects() {
      match effect {
        Effect::Taste(job) => jobs.push(*job),
        other => others.push(other),
      }
    }
    if jobs.is_empty() {
      return others;
    }
    for mut job in jobs {
      for order in &mut job.orders {
        if let riff_app::taste::Order::Rebuild(input) = order {
          input.dir = d.dir().to_path_buf();
        }
      }
      d.send(Message::Taste(Box::new(job.run())));
    }
  }
}

/// "Right now" on an invented journal: songs of the morning and of the night, at 8 h and at 23 h.
#[test]
#[ignore]
fn now_row() {
  use riff_app::clock::Clock;
  use riff_app::listen_log::{ListenLog, Read, SongInfo};
  use riff_app::neighbours::{Reply, Reserve};
  use riff_app::player::Asked;
  use riff_taste::{Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, SongId, Source};

  /// 2026-12-29 at 08:00 in Paris.
  const MORNING: i64 = 1_798_527_600_000;
  const HOUR: i64 = 3_600_000;
  const NAMES: [&str; 6] = [
    "Night Drive",
    "Paper Planes",
    "A very long song title that cannot possibly fit in its column",
    "Golden Hour",
    "Static",
    "Coastline",
  ];
  let invented = |n: usize| Track {
    id: Some(format!("now{n:08}")),
    title: Some(format!("{} {}", NAMES[n % NAMES.len()], n + 1)),
    artist: Some(format!("Artist {}", n / 8 + 1)),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  };
  // Each day: a morning of the first eight songs, a night of the next eight, and an afternoon that mixes both,
  // which makes one world of them.
  let mut log = ListenLog::new(7);
  log.extend((0..24_i64).flat_map(|day| {
    (0..18_usize).map(move |turn| {
      let (part, place) = (turn / 6, turn % 6);
      let song = (place + day as usize * 3) % 8;
      let n = [song, 8 + song, place % 2 * 8 + (song + place / 2) % 8][part];
      let hour = [0, 15, 7][part];
      let track = invented(n);
      let listen = Listen {
        song: SongId::new(&format!("ytmusic:now{n:08}")),
        device: Device {
          id: DeviceId(0),
          kind: DeviceKind::Computer,
        },
        source: Source::Riff,
        start: Moment {
          ms: MORNING - (day + 1) * 24 * HOUR + hour * HOUR + (turn % 6) as i64 * 240_000,
          offset_minutes: 60,
        },
        estimated: false,
        lasted: Some(200),
        heard: Some(200),
        idle_start: Some(0),
        idle_end: Some(0),
        muted: false,
        end: Some(End::Ended),
        origin: Origin::List,
        picked: true,
        kept: false,
      };
      let info = SongInfo {
        title: track.title.unwrap_or_default(),
        artist: track.artist.unwrap_or_default(),
        seconds: Some(200),
      };
      (listen, info)
    })
  }));

  let mut app = drive_app();
  app.clock = Clock::fixed(MORNING, 60);
  app.data.favorites = (0..30).map(invented).collect();
  app.data.history = (24..34).map(invented).collect();
  app.data.playlists.clear();
  app.data.song_mixes = None;
  app.screen = riff_app::screens::Screen::Settings;
  let mut d = Driver::new("now_row", app);
  d.send(Message::ListenLogRead(Box::new(Read { log, dirty: false })));
  let reserve = Reserve::load(&d.dir().join("neighbours.json"), MORNING);
  d.send(Message::Neighbours(Reply::Loaded(Box::new(reserve))));
  run_engine(&mut d);

  d.click_id("nav-home");
  assert!(d.app.ui.home.now.list.tracks.is_empty());
  d.advance(SETTLE);
  d.leave();
  both_sizes(&mut d, "waiting");
  let waiting = place(&mut d, "Jump back in");
  run_engine(&mut d);
  d.advance(SETTLE);
  let row = d.app.ui.home.now.list.tracks.clone();
  assert!(row.len() >= 8, "{} songs", row.len());
  // The line of the reasons comes with them: nothing is kept for it before.
  let moved = place(&mut d, "Jump back in").y - waiting.y;
  assert!((0.0..24.0).contains(&moved), "one line at most: {moved}");
  both_sizes(&mut d, "morning");
  assert!(
    shows(&mut d, "Often in the morning"),
    "{:?}",
    d.visible_texts()
  );

  // Two seconds on the screen: the sensors tell, and the engine keeps what was shown.
  d.app.clock = Clock::fixed(MORNING + HOUR / 4, 60);
  d.take_effects();
  std::thread::sleep(Duration::from_millis(2_100));
  d.snap("seen");
  let effects = run_engine(&mut d);
  assert!(
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::WriteTaste(_))),
    "{effects:?}"
  );

  // Scrolled off the page, the row says it left: the page scrolls, not only the row.
  d.resize(Size::new(1280.0, 720.0));
  d.wheel(Point::new(760.0, 600.0), -30.0);
  d.advance(SETTLE);
  d.snap("scrolled");
  std::thread::sleep(Duration::from_millis(2_100));
  d.snap("scrolled-after");
  let log = std::fs::read_to_string(d.dir().join("steps.txt")).expect("the log");
  assert!(log.contains("Now(Row(false))"), "the sensor of the row");
  d.wheel(Point::new(760.0, 600.0), 30.0);
  d.resize(SIZE);
  d.advance(SETTLE);

  // A long title is cut, and said whole on hover.
  let long = d
    .visible_texts()
    .into_iter()
    .find(|(text, _)| text.starts_with("A very long song title"))
    .expect("the long title is on screen")
    .1;
  d.hover(long.center());
  d.advance(SETTLE);
  d.snap("long-title");
  d.leave();

  let french = I18n::load("fr", Path::new("absent"));
  d.app.i18n = Arc::new(french);
  d.advance(SETTLE);
  both_sizes(&mut d, "morning-fr");

  // At 23 h, "Refresh" shows other columns at once.
  d.app.i18n = Arc::new(I18n::default());
  d.app.clock = Clock::fixed(MORNING + 15 * HOUR, 60);
  d.click_id("home-now-refresh");
  run_engine(&mut d);
  d.advance(SETTLE);
  d.leave();
  assert!(shows(&mut d, "Often at night"), "{:?}", d.visible_texts());
  both_sizes(&mut d, "night");

  // No column has anything to say: no title, and no line left for one.
  let titled = place(&mut d, "Jump back in").y;
  for column in &mut d.app.ui.home.now.list.columns {
    column.reason = riff_app::now_row::Reason::Good;
  }
  both_sizes(&mut d, "untitled");
  assert!(place(&mut d, "Jump back in").y < titled - 15.0, "no blank");
  assert!(!shows(&mut d, "Often at night"));

  // A click plays the whole row from there.
  let row = d.app.ui.home.now.list.tracks.clone();
  let title = row[1].title.clone().expect("a title");
  d.click_text(&title);
  assert_eq!(d.app.player.queue, row);
  assert_eq!(d.app.player.index, Some(1));
  assert_eq!(d.app.player.asked, Asked::picked(Origin::Now));

  open_settings(&mut d);
  d.send(Message::Settings(SettingsMessage::Search(
    "home".to_string(),
  )));
  d.advance(SETTLE);
  d.leave();
  both_sizes(&mut d, "settings");
  d.click_id("home-section-sp-now-sec");
  assert_eq!(d.app.settings.home_hidden, ["sp-now-sec"]);
  d.send(Message::Settings(SettingsMessage::Search(String::new())));
  d.click_id("nav-home");
  d.advance(SETTLE);
  assert!(!shows(&mut d, "Right now"));
  d.snap("off");
}

/// The history of a Last.fm account: offered, read page by page, cancelled, read to the end, and after a refusal.
#[test]
#[ignore]
fn lastfm_history() {
  let window = Size::new(1280.0, 720.0);
  for lang in ["en", "fr"] {
    let mut app = drive_app();
    app.i18n = I18n::load(lang, Path::new("absent")).into();
    app.ui.manage.lastfm.connected = true;
    app.settings.lastfm_user = "nova".to_string();
    let mut d = Driver::new(&format!("lastfm_history_{lang}"), app);
    d.resize(window);
    d.app.update(Message::ListenLogRead(Box::new(
      riff_app::listen_log::Read {
        log: Default::default(),
        dirty: false,
      },
    )));
    open_settings(&mut d);
    d.send(Message::Settings(SettingsMessage::Search(
      "Last.fm".to_string(),
    )));
    d.advance(SETTLE);
    let shot = |d: &mut Driver, name: &str| {
      d.advance(SETTLE);
      d.leave();
      d.snap_crop(name, Rectangle::new(Point::ORIGIN, window));
    };
    let answer = |d: &mut Driver, value: serde_json::Value| {
      let token = d.app.ui.manage.lastfm.read_token;
      d.send(Message::Ui(UiMessage::Reply(
        ReplyTag::Manage(ManageReply::LastfmHistory(token)),
        Ok(value),
      )));
    };
    let page = |number: u32| {
      serde_json::json!({ "success": true, "page": number, "pages": 41,
        "listens": [{ "artist": "Nova", "title": "Aube", "at": 1_790_000_000 }] })
    };
    let t = |d: &Driver, key: &str| d.app.i18n.t(key);
    let shows = |d: &mut Driver, wanted: &str| d.visible_texts().iter().any(|(t, _)| t == wanted);

    shot(&mut d, "offered");
    let read = t(&d, "Read my listening history");
    d.click_text(&read);
    assert!(d.app.ui.manage.lastfm.read.is_some(), "{lang}");
    shot(&mut d, "asked");
    answer(&mut d, page(1));
    shot(&mut d, "page-2-of-41");
    let cancel = t(&d, "Cancel");
    d.click_text(&cancel);
    assert!(d.app.ui.manage.lastfm.read.is_none(), "{lang}");
    shot(&mut d, "cancelled");
    assert!(shows(&mut d, &read), "{lang}");

    d.click_text(&read);
    answer(
      &mut d,
      serde_json::json!({ "success": false, "code": 17, "listens": [] }),
    );
    shot(&mut d, "hidden");

    d.click_text(&read);
    d.take_effects();
    answer(
      &mut d,
      serde_json::json!({ "success": true, "page": 1, "pages": 1, "listens": [] }),
    );
    assert!(d.app.data.lastfm_read_ms > 0, "{lang}");
    shot(&mut d, "read");
    assert!(!shows(&mut d, &read), "{lang}");
    d.take_effects();
  }
}

/// The menu of a proposed song, why it was proposed, a refusal taken back, then what "Your listening" keeps.
#[test]
#[ignore]
fn why_this_song() {
  use riff_app::clock::Clock;

  /// 2026-12-29 at 08:00 in Paris.
  const MORNING: i64 = 1_798_527_600_000;
  const HOUR: i64 = 3_600_000;
  let invented = |n: usize| Track {
    id: Some(format!("why{n:08}")),
    title: Some(format!("Harbour light {}", n + 1)),
    artist: Some(format!("Artist {}", n / 8 + 1)),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  };
  // Every morning the same eight songs, every evening eight others.
  let mut log = ListenLog::new(7);
  log.extend((0..20_i64).flat_map(|day| {
    (0..8_usize).map(move |turn| {
      let (hour, first) = [(0, 0), (12, 8)][turn % 2];
      let n = first + (turn / 2 + day as usize) % 8;
      let listen = Listen {
        song: SongId::new(&format!("ytmusic:why{n:08}")),
        device: Device {
          id: DeviceId(0),
          kind: DeviceKind::Computer,
        },
        source: Source::Riff,
        start: Moment {
          ms: MORNING - (day + 1) * 24 * HOUR + hour * HOUR + turn as i64 * 240_000,
          offset_minutes: 60,
        },
        estimated: false,
        lasted: Some(200),
        heard: Some(200),
        idle_start: Some(0),
        idle_end: Some(0),
        muted: false,
        end: Some(End::Ended),
        origin: Origin::List,
        picked: true,
        kept: false,
      };
      let info = SongInfo {
        title: format!("Harbour light {}", n + 1),
        artist: format!("Artist {}", n / 8 + 1),
        seconds: Some(200),
      };
      (listen, info)
    })
  }));

  let mut app = drive_app();
  app.clock = Clock::fixed(MORNING, 60);
  app.data.favorites = (0..30).map(invented).collect();
  app.data.history = (24..30).map(invented).collect();
  app.data.playlists.clear();
  app.data.song_mixes = None;
  for n in 0..30 {
    for _ in 0..3 {
      app
        .stats
        .record_play(&invented(n), "ytmusic", MORNING - 24 * HOUR);
    }
  }
  app.screen = Screen::Settings;
  let mut d = Driver::new("why_this_song", app);
  d.send(Message::ListenLogRead(Box::new(Read { log, dirty: false })));
  let reserve = Reserve::load(&d.dir().join("neighbours.json"), MORNING);
  d.send(Message::Neighbours(Reply::Loaded(Box::new(reserve))));
  run_engine(&mut d);
  d.click_id("nav-home");
  run_engine(&mut d);
  d.advance(SETTLE);
  d.leave();

  let song = d.app.ui.home.now.list.tracks[0].clone();
  let title = song.title_text().to_string();
  let small = Size::new(1280.0, 720.0);
  let open_menu = |d: &mut Driver| {
    let at = place(d, &title).center();
    d.right_click_text(&title);
    d.advance(SETTLE);
    assert!(d.app.menu.is_some(), "a menu at {at:?}");
  };
  open_menu(&mut d);
  d.snap("menu-1080");
  d.escape();
  d.resize(small);
  d.advance(SETTLE);
  open_menu(&mut d);
  d.snap("menu-720");
  d.click_text("Why this song?");
  d.advance(SETTLE);
  d.snap("why-720");
  d.resize(SIZE);
  d.advance(SETTLE);
  d.snap("why-1080");
  d.click_text("Close");
  d.advance(SETTLE);

  open_menu(&mut d);
  d.click_text("Less like this");
  run_engine(&mut d);
  d.advance(SETTLE);
  let held = |d: &Driver| d.app.ui.home.now.list.tracks.contains(&song);
  assert!(!held(&d));
  d.snap("refused");
  // A frame of the picture may date the clock again: the toast has settled after this one.
  d.advance(SETTLE);
  d.click_id("toast-undo");
  run_engine(&mut d);
  d.advance(SETTLE);
  assert!(held(&d));
  d.snap("undone");
  open_menu(&mut d);
  d.click_text("Not now");
  run_engine(&mut d);
  d.advance(SETTLE);
  assert!(!held(&d));

  d.send(Message::Navigate(Screen::Listening));
  run_engine(&mut d);
  d.advance(SETTLE);
  d.leave();
  let learned = &d.app.ui.listening.learned;
  assert!(learned.hours.is_some() && !learned.habits.is_empty());
  assert_eq!(learned.set_aside.len(), 1);
  d.snap("listening-1080");
  d.wheel(Point::new(960.0, 600.0), -60.0);
  d.advance(SETTLE);
  d.leave();
  d.snap("listening-end-1080");
  d.resize(small);
  d.wheel(Point::new(760.0, 400.0), -60.0);
  d.advance(SETTLE);
  d.leave();
  d.snap("listening-end-720");
  d.wheel(Point::new(760.0, 400.0), 4.0);
  d.advance(SETTLE);
  d.leave();
  d.snap("listening-middle-720");

  d.app.i18n = Arc::new(I18n::load("fr", Path::new("absent")));
  d.advance(SETTLE);
  d.snap("listening-fr-720");
  d.resize(SIZE);
  d.wheel(Point::new(960.0, 600.0), -60.0);
  d.advance(SETTLE);
  d.leave();
  d.snap("listening-fr-1080");
  d.wheel(Point::new(960.0, 600.0), 60.0);
  d.advance(SETTLE);
  d.click_text("Effacer");
  d.advance(SETTLE);
  d.snap("clear-fr");
}

/// The cards of the mixes on an invented journal, the page of one, "Refresh", in English and in French.
#[test]
#[ignore]
fn mixes() {
  use riff_app::clock::Clock;
  use riff_app::listen_log::{ListenLog, Read, SongInfo};
  use riff_app::neighbours::{Reply, Reserve};

  /// 2026-12-29 at 08:00 in Paris.
  const MORNING: i64 = 1_798_527_600_000;
  const HOUR: i64 = 3_600_000;
  const NAMES: [&str; 6] = [
    "Night Drive",
    "Paper Planes",
    "Slow Motion",
    "Golden Hour",
    "Static",
    "Coastline",
  ];
  let invented = |n: usize| Track {
    id: Some(format!("mix{n:08}")),
    title: Some(format!("{} {}", NAMES[n % NAMES.len()], n + 1)),
    artist: Some(match n / 8 {
      0 => "The Very Long Named Orchestra Of The Northern Lights".to_string(),
      part => format!("Painter {part}"),
    }),
    duration: Some(200.0),
    platform: Some("ytmusic".to_string()),
    thumbnail: Some(format!("https://covers.invalid/mix{n}.jpg")),
    ..Track::default()
  };
  // Three crowds of 64 songs, each with its own days: the morning and the evening ones lately, the third long ago.
  let mut log = ListenLog::new(7);
  log.extend((0..3_usize).flat_map(|crowd| {
    (0..10_i64).flat_map(move |time| {
      (0..64_usize).map(move |place| {
        let n = crowd * 64 + place;
        let days = [1, 1, 45][crowd] + time * 2 + i64::from(crowd == 1);
        let hour = [0, 12, 4][crowd];
        let track = invented(n);
        let listen = Listen {
          song: SongId::new(&format!("ytmusic:mix{n:08}")),
          device: Device {
            id: DeviceId(0),
            kind: DeviceKind::Computer,
          },
          source: Source::Riff,
          start: Moment {
            ms: MORNING - days * 24 * HOUR + hour * HOUR + place as i64 * 210_000,
            offset_minutes: 60,
          },
          estimated: false,
          lasted: Some(200),
          heard: Some(200),
          idle_start: Some(0),
          idle_end: Some(0),
          muted: false,
          end: Some(End::Ended),
          origin: Origin::List,
          picked: true,
          kept: false,
        };
        let info = SongInfo {
          title: track.title.unwrap_or_default(),
          artist: track.artist.unwrap_or_default(),
          seconds: Some(200),
        };
        (listen, info)
      })
    })
  }));

  let mut app = drive_app();
  app.clock = Clock::fixed(MORNING, 60);
  app.data.favorites = (0..192).map(invented).collect();
  app.data.history = (20..30).map(invented).collect();
  app.data.playlists.clear();
  app.data.song_mixes = None;
  app.settings.home_order = ["sp-songs-sec", "sp-now-sec", "sp-quick-sec"]
    .map(str::to_string)
    .into();
  app.screen = riff_app::screens::Screen::Settings;
  let mut d = Driver::new("mixes", app);
  d.send(Message::ListenLogRead(Box::new(Read { log, dirty: false })));
  let reserve = Reserve::load(&d.dir().join("neighbours.json"), MORNING);
  d.send(Message::Neighbours(Reply::Loaded(Box::new(reserve))));
  run_engine(&mut d);
  d.click_id("nav-home");
  let effects = run_engine(&mut d);
  assert!(
    !format!("{effects:?}").contains("/api/radio"),
    "{effects:?}"
  );
  d.advance(SETTLE);
  d.leave();

  let titles = |d: &Driver| -> Vec<String> {
    let mixes = d.app.data.daily_mixes.iter();
    let mixes = mixes.flat_map(|mixes| &mixes.mixes);
    mixes.filter_map(|mix| mix.title.clone()).collect()
  };
  assert_eq!(
    titles(&d)[..3],
    ["Morning mix", "On repeat", "Rediscover"],
    "{:?}",
    titles(&d)
  );
  assert!(titles(&d).contains(&"Daily Mix 1".to_string()));
  let now: BTreeSet<&str> = d.app.now_songs().map(SongId::as_str).collect();
  assert!(!now.is_empty());
  let mixes = d.app.data.daily_mixes.as_ref().expect("mixes");
  for one in mixes.mixes.iter().flat_map(|mix| &mix.tracks) {
    let id = one.id.as_deref().expect("id");
    assert!(!now.contains(format!("ytmusic:{id}").as_str()), "{id}");
  }
  both_sizes(&mut d, "cards");
  assert!(shows(&mut d, "Morning mix") && shows(&mut d, "Daily Mixes"));
  d.scroll_row(HomeRow::Made, 10_000.0);
  both_sizes(&mut d, "cards-end");
  d.scroll_row(HomeRow::Made, 0.0);

  d.click_text("Morning mix");
  d.advance(SETTLE);
  d.leave();
  assert!(d.app.ui.album.is_mix());
  both_sizes(&mut d, "page");

  d.click_id("nav-home");
  run_engine(&mut d);
  d.advance(SETTLE);
  let before = d.app.data.daily_mixes.clone();
  d.send(Message::Ui(UiMessage::HomeRefresh));
  run_engine(&mut d);
  d.advance(SETTLE);
  d.leave();
  assert_ne!(d.app.data.daily_mixes, before, "drawn again");
  d.snap("refreshed");

  d.app.i18n = Arc::new(I18n::load("fr", Path::new("absent")));
  // A world of beats says so under its artists.
  let mixes = d.app.data.daily_mixes.as_mut().expect("mixes");
  if let Some(world) = mixes
    .mixes
    .iter_mut()
    .find(|mix| mix.title.as_deref() == Some("Daily Mix 1"))
  {
    world.extra.insert("noLyrics".to_string(), true.into());
  }
  d.advance(SETTLE);
  d.leave();
  both_sizes(&mut d, "cards-fr");
  assert!(shows(&mut d, "Mix du matin") && shows(&mut d, "En boucle"));
  d.scroll_row(HomeRow::Made, 10_000.0);
  both_sizes(&mut d, "cards-end-fr");
  d.scroll_row(HomeRow::Made, 0.0);
  d.click_text("Mix du matin");
  d.advance(SETTLE);
  d.leave();
  both_sizes(&mut d, "page-fr");
}

/// Every row and every button of the home, without any account.
#[test]
#[ignore]
fn whole_without_account() {
  whole::without_account();
}

/// The same listener with a YouTube Music and a Last.fm account, whose answers are invented, then signed out of both.
#[cfg(windows)]
#[test]
#[ignore]
fn whole_with_accounts() {
  whole::with_accounts();
}

/// A new profile, without any account: from an empty home to one of its own.
#[test]
#[ignore]
fn whole_newcomer() {
  whole::newcomer();
}

/// The notice of a newer version on the home: offered, downloading, failed, closed. The page under it never moves.
#[test]
#[ignore]
fn update_notice() {
  let mut app = drive_app();
  app.playback.is_playing = false;
  let mut d = Driver::new("update_notice", app);
  let small = Size::new(1280.0, 720.0);
  let french = || I18n::load("fr", Path::new("absent")).into();
  d.leave();
  d.snap_crop("home-en-1080", Rectangle::with_size(SIZE));
  d.app.i18n = french();
  d.resize(small);
  d.snap_crop("home-fr-720", Rectangle::with_size(small));
  d.app.i18n = I18n::default().into();
  d.resize(SIZE);
  let rows = |d: &mut Driver| -> Vec<Rectangle> {
    let texts = d.visible_texts();
    let titles = texts
      .iter()
      .filter(|(text, _)| text == "For you" || text == "Trending now");
    titles.map(|(_, bounds)| *bounds).collect()
  };
  let before = rows(&mut d);
  assert!(!before.is_empty());

  let release = Release {
    version: "9.9.9".to_string(),
    notes: String::new(),
    url: "https://github.com/pouskit/riff-rs/releases/tag/v9.9.9".to_string(),
  };
  d.send(Message::UpdateChecked(Ok(Outcome::Available(release))));
  d.leave();
  d.snap_crop("offered-en-1080", Rectangle::with_size(SIZE));
  assert_eq!(rows(&mut d), before, "the notice pushes nothing");
  let shown = |d: &mut Driver, wanted: &str| {
    d.visible_texts()
      .iter()
      .any(|(text, _)| text.starts_with(wanted))
  };
  assert!(shown(&mut d, "Version available: 9.9.9"));
  // It hides no button of the first section.
  for size in [SIZE, small] {
    d.resize(size);
    let card = d.bounds("update-notice");
    for name in ["home-refresh", "home-discovery", "home-radio"] {
      let button = d.bounds(name);
      assert!(!card.intersects(&button), "{name} {button:?} {card:?}");
    }
  }
  d.app.i18n = french();
  d.snap_crop("offered-fr-720", Rectangle::with_size(small));
  d.app.i18n = I18n::default().into();
  d.resize(SIZE);

  d.take_effects();
  if update_install::can_install() {
    d.click_text("Install");
    let asked = d.take_effects();
    assert!(
      matches!(asked.as_slice(), [Effect::InstallUpdate(release)] if release.version == "9.9.9"),
      "{asked:?}"
    );
    d.send(Message::UpdateInstallEvent(InstallEvent::Progress(42)));
    d.leave();
    d.snap_crop("downloading-en-1080", Rectangle::with_size(SIZE));
    assert!(shown(&mut d, "Downloading… 42 %"));
    assert!(!shown(&mut d, "Install"));
    let error = InstallError::Network("connection reset by peer".to_string());
    d.send(Message::UpdateInstallEvent(InstallEvent::Failed(error)));
    d.app.i18n = french();
    d.resize(small);
    d.leave();
    d.snap_crop("failed-fr-720", Rectangle::with_size(small));
    assert!(shown(&mut d, "Échec de la mise à jour :") && shown(&mut d, "Installer"));
    d.app.i18n = I18n::default().into();
    d.resize(SIZE);
  } else {
    d.click_text("Open release page");
    assert!(matches!(d.take_effects().as_slice(), [Effect::OpenUrl(_)]));
  }

  d.click_id("update-close");
  d.leave();
  d.snap_crop("closed-en-1080", Rectangle::with_size(SIZE));
  assert!(!shown(&mut d, "Version available:"));
  assert_eq!(rows(&mut d), before);
  d.send(Message::Navigate(Screen::Liked));
  d.send(Message::Navigate(Screen::Home));
  d.advance(SETTLE);
  assert!(
    !shown(&mut d, "Version available:"),
    "until the next launch"
  );
}

/// The liked tracks page in French: the menu of a title uses the same word as the list, and so does the
/// search field (a placeholder, read in the images).
#[test]
#[ignore]
fn liked_wording() {
  let mut d = Driver::new("liked_wording", drive_app());
  d.app.i18n = I18n::load("fr", Path::new("absent")).into();
  d.send(Message::Navigate(Screen::Liked));
  let title = d.app.data.favorites[1].title_text().to_string();
  let mut seen = Vec::new();
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    d.resize(size);
    d.advance(SETTLE);
    d.right_click_text(&title);
    d.advance(SETTLE);
    d.snap(&format!("menu-fr-{}", size.height));
    seen.push(menu_labels(&d));
    d.escape();
  }
  for menu in seen {
    assert!(menu.contains(&"Ne plus aimer".to_string()), "{menu:?}");
  }
}

/// A playlist page: every criterion of its sort menu, a second press turning it around, then "Delete playlist" at the
/// end of its "..." menu, with "Undo".
#[test]
#[ignore]
fn playlist_sort() {
  let mut app = drive_app();
  app.data.playlists[0].tracks[0].album = None;
  app.data.playlists[0].tracks[0].duration = None;
  let mut d = Driver::new("playlist_sort", app);
  d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  let stored = night_road(&d);
  let shown = |d: &Driver| -> Vec<String> {
    let list = &d.app.data.playlists[0].tracks;
    let order = &d.app.ui.playlist_order;
    order.iter().filter_map(|&at| list[at].id.clone()).collect()
  };
  for (lang, size) in [("fr", SIZE), ("en", Size::new(1280.0, 720.0))] {
    d.resize(size);
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    let t = |d: &Driver, key: &str| d.app.i18n.t(key);
    let (title, duration, manual) = (t(&d, "Title"), t(&d, "Duration"), t(&d, "Manual order"));
    d.advance(SETTLE);
    d.click_text(&manual);
    d.click_text(&title);
    assert_eq!(d.app.data.playlist_sort, SortMode::TitleAsc);
    d.advance(SETTLE);
    d.click_text(&format!("{title} \u{2191}"));
    d.advance(SETTLE);
    d.hover(NEUTRAL);
    d.snap(&format!("sort-menu-{lang}-{}", size.height));
    // The row of the chosen criterion, under the button that shows the same words.
    d.click_text_nth(&format!("{title} \u{2191}"), 1);
    assert_eq!(d.app.data.playlist_sort, SortMode::TitleDesc);
    d.advance(SETTLE);
    d.click_text(&format!("{title} \u{2193}"));
    // The last row is whole, and takes its press: the track without a duration is last.
    d.click_text(&duration);
    assert_eq!(d.app.data.playlist_sort, SortMode::DurationAsc);
    assert_eq!(shown(&d).last().map(String::as_str), Some("track-0"));
    d.advance(SETTLE);
    d.click_text(&format!("{duration} \u{2191}"));
    d.click_text(&manual);
    assert_eq!(shown(&d), stored);
    assert_eq!(night_road(&d), stored);
    d.advance(SETTLE);
    d.click_id("list-more");
    d.advance(SETTLE);
    d.snap(&format!("more-menu-{lang}-{}", size.height));
    let delete = t(&d, "Delete playlist");
    assert_eq!(menu_labels(&d).last(), Some(&delete));
    d.click_text(&delete);
    assert!(d.app.data.playlist("pl-1").is_none() && d.app.dialog.is_none());
    d.advance(SETTLE);
    d.hover(NEUTRAL);
    d.snap(&format!("deleted-{lang}-{}", size.height));
    d.click_id("toast-undo");
    assert_eq!(night_road(&d), stored);
    toast_gone(&mut d);
    d.send(Message::Ui(UiMessage::OpenPlaylist("pl-1".to_string())));
  }

  // One title only: the menu is longer than the page, and its last row still takes its press.
  d.app.data.playlists[0].tracks.truncate(1);
  d.app.i18n = I18n::load("en", Path::new("absent")).into();
  d.send(Message::Ui(UiMessage::PlaylistQuery("zzz".to_string())));
  d.advance(SETTLE);
  d.click_text("Manual order");
  d.advance(SETTLE);
  d.snap("sort-menu-nothing-found");
  d.click_text("Duration");
  assert_eq!(d.app.data.playlist_sort, SortMode::DurationAsc);
}

/// A reply of the search, `seconds` 0 when the answer has no duration for the title.
fn found_songs(songs: &[(&str, u32)]) -> serde_json::Value {
  let items: Vec<serde_json::Value> = songs
    .iter()
    .map(|(id, seconds)| {
      serde_json::json!({
        "kind": "song", "id": id, "title": format!("Song {id}"), "artist": "Daft Punk",
        "duration": seconds, "url": format!("https://exemple.invalid/{id}"), "platform": "ytmusic",
      })
    })
    .collect();
  serde_json::json!({ "success": true, "items": items })
}

fn search_answered(d: &mut Driver, query: &str, found: serde_json::Value) {
  d.send(Message::Ui(UiMessage::SearchInput(query.to_string())));
  d.send(Message::Ui(UiMessage::SearchSubmit));
  let tag = ReplyTag::Search {
    token: d.app.ui.search.token,
    filter: SearchFilter::All,
  };
  d.send(Message::Ui(UiMessage::Reply(tag, Ok(found))));
  d.advance(SETTLE);
}

/// The results page: durations over an hour and completed ones, then no result at all, with what it offers; the field
/// empties on the way out and fills again on the way back.
#[test]
#[ignore]
fn search_page() {
  let mut d = Driver::new("search_page", drive_app());
  let long = "the extended anniversary remix of a song whose name never seems to end, live at the \
    very last night of the summer festival, remastered from the original tapes";
  let count = |d: &mut Driver, wanted: &str| {
    let texts = d.visible_texts();
    texts.iter().filter(|(text, _)| text == wanted).count()
  };
  for (lang, size) in [("fr", SIZE), ("en", Size::new(1280.0, 720.0))] {
    d.resize(size);
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    d.app.data.platform = "ytmusic".to_string();
    let songs = [("aaaaaaaaaaa", 6260), ("track-3", 0), ("ccccccccccc", 0)];
    search_answered(&mut d, "daft punk", found_songs(&songs));
    d.app.playback.duration = Some(Duration::from_secs(6260));
    d.app.playback.position = Duration::from_secs(3725);
    d.leave();
    d.snap(&format!("all-{lang}-{}", size.height));
    // The row and the end of the playback bar, on one line each; the library knew "track-3".
    assert_eq!(count(&mut d, "1:44:20"), 2);
    assert_eq!(count(&mut d, "1:02:05"), 1);
    assert_eq!(count(&mut d, "3:21"), 1);
    assert_eq!(count(&mut d, "0:00"), 0);

    let query = if size == SIZE { "zzzz" } else { long };
    search_answered(&mut d, query, found_songs(&[]));
    d.leave();
    d.snap(&format!("nothing-{lang}-{}", size.height));

    d.send(Message::Navigate(Screen::History));
    assert_eq!(d.app.ui.search.input, "");
    d.send(Message::Back);
    assert_eq!(d.app.ui.search.input, query);
    d.advance(SETTLE);

    let elsewhere = d.app.i18n.t("Search on SoundCloud");
    d.click_text(&elsewhere);
    assert_eq!(d.app.data.platform, "soundcloud");
    assert_eq!(d.app.ui.search.query, query);
    let tag = ReplyTag::Search {
      token: d.app.ui.search.token,
      filter: SearchFilter::All,
    };
    let none = serde_json::json!({ "success": true, "tracks": [] });
    d.send(Message::Ui(UiMessage::Reply(tag, Ok(none))));
    d.advance(SETTLE);
    let back = d.app.i18n.t("Search on YouTube Music");
    assert_eq!(count(&mut d, &back), 1, "the way back is offered");
    d.click_text("daft punk");
    assert_eq!(d.app.ui.search.input, "daft punk");
    assert_eq!(d.app.ui.search.query, "daft punk");
  }
}

/// The settings page "About": the donation row under the version, and where its button leads.
#[test]
#[ignore]
fn about_support() {
  let mut d = Driver::new("about_support", drive_app());
  open_settings(&mut d);
  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      d.resize(size);
      d.send(Message::Settings(SettingsMessage::OpenCategory(
        Category::About,
      )));
      d.advance(SETTLE);
      d.leave();
      d.snap(&format!("about-{lang}-{}", size.height));
    }
  }
  d.take_effects();
  let button = d.app.i18n.t("Donate on Ko-fi");
  d.click_text(&button);
  assert_eq!(
    d.take_effects(),
    [Effect::OpenUrl("https://ko-fi.com/pouskit".to_string())]
  );
}

/// Ticks the lyrics, which the bench leaves to the program, then draws them. A first draw reports the sizes, which
/// lays the lines out again.
fn sing(d: &mut Driver) {
  d.leave();
  d.advance(SETTLE);
  d.app.animation_tick(d.app.now, &[0; FREQ_BINS]);
  d.snap("laid-out");
  d.app.animation_tick(d.app.now, &[0; FREQ_BINS]);
  d.advance(SETTLE);
  d.app.animation_tick(d.app.now, &[0; FREQ_BINS]);
}

/// The lyrics in the column, in full screen and in the compact window: the line to come stands out from the others.
#[test]
#[ignore]
fn lyrics_next_line() {
  for (theme, mode) in [("dark", ThemeMode::Dark), ("light", ThemeMode::Light)] {
    let mut app = drive_app();
    app.settings.side_panel = SidePanel::Lyrics;
    let mut d = Driver::new(&format!("lyrics_next_line_{theme}"), app);
    d.send(Message::SetThemeMode(mode));
    // The first line: the bench does not scroll the lyrics.
    d.send(Message::Audio(AudioEvent::Position(Duration::from_secs(
      91,
    ))));
    sing(&mut d);
    let active = d.app.lyrics.active.expect("a line is sung");
    let [next, after] = [1, 2].map(|ahead| d.app.panel_look(active + ahead).opacity);
    assert!(next > after, "{next} {after}");
    d.snap("column");
    d.send(Message::Lyrics(LyricsMessage::OpenTvk));
    sing(&mut d);
    d.snap("full-screen");
    d.escape();
    d.advance(SETTLE);
    d.send(Message::ToggleMiniMode);
    d.send(Message::ToggleMiniLyrics);
    let mini = Size::new(420.0, 400.0);
    d.resize(mini);
    sing(&mut d);
    d.snap_crop("compact", Rectangle::with_size(mini));
  }
}

/// "History" and "My files": their title, and their buttons.
#[test]
#[ignore]
fn page_titles() {
  let mut app = drive_app();
  app.data.local_files = app.data.history.clone();
  let mut d = Driver::new("page_titles", app);
  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      d.resize(size);
      for (name, screen) in [("history", Screen::History), ("files", Screen::Library)] {
        d.send(Message::Navigate(screen));
        d.advance(SETTLE);
        d.leave();
        d.snap(&format!("{name}-{lang}-{}", size.height));
        let title = d.app.i18n.t(screen.title_key());
        assert!(shows(&mut d, &title), "{name} {lang}");
      }
    }
  }
  d.app.data.local_files.clear();
  d.send(Message::Navigate(Screen::Home));
  d.send(Message::Navigate(Screen::Library));
  d.advance(SETTLE);
  d.leave();
  d.snap("files-empty");
}

/// The covers of "Jump back in" follow the rounded left corners of their card.
#[test]
#[ignore]
fn jump_back_in() {
  let mut d = Driver::new("jump_back_in", drive_app());
  for size in [SIZE, Size::new(1280.0, 720.0)] {
    d.resize(size);
    d.advance(SETTLE);
    d.leave();
    let whole = Rectangle::with_size(size);
    let path = d.snap_crop(&format!("home-{}", size.height), whole);
    let shot = image::open(path).expect("reading the PNG").into_rgba8();
    let texts = d.visible_texts();
    // The tile of a recent song of the fixture, under the heading of its row: its title, its artist under it, its
    // cover on the left.
    let section = d.app.i18n.t("Jump back in");
    let below = texts
      .iter()
      .find(|(text, _)| *text == section)
      .expect("row")
      .1
      .y;
    let at = texts
      .iter()
      .position(|(text, bounds)| text == "Midnight City 2" && bounds.y > below)
      .expect("its tile");
    let (title, artist) = (texts[at].1, texts[at + 1].1);
    let side = riff_app::theme::tokens::home::TILE_HEIGHT;
    let left = title.x - riff_app::theme::tokens::home::TILE_GAP - side;
    let top = (title.y + artist.y + artist.height - side) / 2.0;
    let pixel = |x: f32, y: f32| shot.get_pixel(x.round() as u32, y.round() as u32).0;
    let page = pixel(left - 4.0, top + 1.0);
    let near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 8);
    for y in [top + 1.0, top + side - 2.0] {
      assert!(near(pixel(left + 1.0, y), page), "rounded at {y}");
      // On the side of the text, the cover stays square.
      assert!(!near(pixel(left + side - 2.0, y), page), "square at {y}");
      assert!(!near(
        pixel(left + side - 2.0, y),
        pixel(left + side + 3.0, y)
      ));
    }
  }
}

/// Bounds of the first visible text equal to `wanted` in the sidebar, `width` wide.
fn in_sidebar(d: &mut Driver, width: f32, wanted: &str) -> Option<Rectangle> {
  d.visible_texts()
    .into_iter()
    .find(|(text, bounds)| text == wanted && bounds.x < width)
    .map(|(_, bounds)| bounds)
}

/// The two columns of the sidebar list the same pages in the same order; the "+" of the playlists is beside their
/// title, "Settings" is a line of its own, and a 720 px window keeps four playlists in sight.
#[test]
#[ignore]
fn sidebar_columns() {
  let mut app = drive_app();
  let one = app.data.playlists[0].clone();
  for (n, name) in ["Focus", "Road trip", "Sunday", "Workout", "Old favorites"]
    .into_iter()
    .enumerate()
  {
    let mut playlist = one.clone();
    playlist.id = Some(format!("more-{n}"));
    playlist.name = Some(name.to_string());
    app.data.playlists.push(playlist);
  }
  let expanded = app.data.sidebar_width;
  let width = riff_app::theme::tokens::css(expanded as f32);
  let mut d = Driver::new("sidebar_columns", app);
  for lang in ["en", "fr"] {
    d.app.i18n = I18n::load(lang, Path::new("absent")).into();
    for size in [SIZE, Size::new(1280.0, 720.0)] {
      d.resize(size);
      d.app.data.sidebar_width = expanded;
      d.advance(SETTLE);
      d.leave();
      d.snap(&format!("open-{lang}-{}", size.height));
      let lines = ["nav-home", "nav-explore", "nav-history", "nav-files"].map(|id| d.bounds(id));
      assert!(
        lines.windows(2).all(|pair| pair[0].y < pair[1].y),
        "{lines:?}"
      );
      let settings = d.bounds("sidebar-settings");
      assert!(settings.y > lines[3].y && settings.width == lines[0].width);
      let title = d.app.i18n.t("Playlists").to_uppercase();
      let title = in_sidebar(&mut d, width, &title).expect("the title of the playlists");
      let plus = d.bounds("sidebar-new-playlist");
      assert!(plus.x >= title.x + title.width, "{plus:?} {title:?}");
      assert!((plus.center_y() - title.center_y()).abs() < 8.0);
      for name in ["Night road", "Concentration", "Focus", "Road trip"] {
        let found = in_sidebar(&mut d, width, name).expect(name);
        // The title of a row, then its line of detail under it.
        assert!(found.y + 2.0 * found.height + 8.0 <= settings.y, "{name}");
      }

      d.app.data.sidebar_width = 84;
      d.advance(SETTLE);
      d.leave();
      d.snap(&format!("rail-{lang}-{}", size.height));
      let rail = [
        "rail-home",
        "rail-explore",
        "rail-history",
        "rail-library",
        "rail-liked",
        "rail-albums",
        "rail-playlists",
        "rail-settings",
        "rail-new-playlist",
      ];
      let tops = rail.map(|id| d.visible_names().into_iter().find(|(name, _)| name == id));
      let tops = tops.map(|found| found.expect("on screen").1.y);
      assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "{tops:?}");
    }
  }
  d.app.data.sidebar_width = expanded;
  d.advance(SETTLE);
  d.click_id("sidebar-new-playlist");
  assert!(matches!(d.app.ui.modal, Some(Modal::CreatePlaylist { .. })));
}
