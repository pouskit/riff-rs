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
//! cargo test -p riff-app --test ui_drive --locked -- --ignored --nocapture
//! ```
//!
//! Output: `target/ui-drive/<scenario>/<NN>-<step>.png` (1920x1080) and `target/ui-drive/<scenario>/steps.txt`
//! (actions, messages, effects and the visible texts with their bounds after each snapshot).
//! `RIFF_DRIVE_DIR=<dir>` replaces `target/ui-drive`. `ICED_TEST_BACKEND=<name>` picks the renderer.
//! One scenario only: add its name, e.g. `-- --ignored --nocapture settings_pages`.

use iced::Point;
use riff_app::app::{Effect, Message};
use riff_app::manage::{FolderKind, ManageMessage};
use riff_app::theme::fonts::UiFont;
use riff_app::ui::UiMessage;
use std::path::Path;
use std::time::Duration;

#[path = "support/drive.rs"]
mod drive;

use drive::{Driver, drive_app};

/// Settle time of the slide of the playback panel and of a hover fade.
const SETTLE: Duration = Duration::from_millis(1000);

// Icon buttons are drawn as SVG, which `iced_selector` cannot match: their centers, read on a snapshot.
/// Gear of the sidebar, opens the settings.
const SIDEBAR_SETTINGS: Point = Point::new(55.0, 959.0);
/// Playback bar: shuffle, queue, lyrics, audio settings, like.
const BAR_SHUFFLE: Point = Point::new(857.0, 1019.0);
const BAR_QUEUE: Point = Point::new(1644.0, 1035.0);
const BAR_LYRICS: Point = Point::new(1689.0, 1035.0);
const BAR_AUDIO: Point = Point::new(1735.0, 1035.0);
const BAR_LIKE: Point = Point::new(483.0, 1035.0);
/// Top bar: compact mini player button.
const TOP_MINI_PLAYER: Point = Point::new(1743.0, 19.0);
/// Option `Verdana` of the open `Interface font` list, and the list itself.
const FONT_LIST: Point = Point::new(1056.0, 471.0);
const FONT_VERDANA: Point = Point::new(781.0, 707.0);
/// Half sides of a button and of the ring around it where its tooltip is drawn, and the least number of pixels
/// a tooltip changes there.
const BUTTON_HALF: f32 = 24.0;
const RING_HALF: f32 = 90.0;
const TOOLTIP_PIXELS: usize = 400;
/// Out of every button and of the panels.
const NEUTRAL: Point = Point::new(960.0, 540.0);

fn open_settings(d: &mut Driver) {
  d.click_at(SIDEBAR_SETTINGS);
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
  d.send(Message::Ui(UiMessage::ClearQueue));
  d.advance(SETTLE);
  d.hover(NEUTRAL);
  d.snap("panel-after-clear-queue");
  assert!(d.app.player.queue.len() < queued, "the queue was emptied");
  assert!(
    d.app.player.current.is_some(),
    "clearing the queue keeps the playing track"
  );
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
  for page in ["Home", "Playback", "Lyrics"] {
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

#[test]
#[ignore]
fn interface_font() {
  let mut d = Driver::new("interface_font", drive_app());
  open_settings(&mut d);
  d.click("Interface");
  d.leave();
  d.snap("interface-page");
  d.click_at(FONT_LIST);
  d.snap("font-list-open");
  d.take_effects();
  d.click_at(FONT_VERDANA);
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

/// Pixels that differ between two snapshots in the ring around `center`, outside the button itself (`BUTTON_HALF`)
/// and up to `RING_HALF`: where a tooltip is drawn. The tooltip overlay is not part of the widget tree that
/// `iced_selector` walks, so its text cannot be asserted.
fn changed_in_ring(before: &Path, after: &Path, center: Point) -> usize {
  let before = image::open(before).expect("reading the PNG").into_rgba8();
  let after = image::open(after).expect("reading the PNG").into_rgba8();
  assert_eq!(before.dimensions(), after.dimensions());
  before
    .enumerate_pixels()
    .filter(|(x, y, pixel)| {
      let (dx, dy) = ((*x as f32 - center.x).abs(), (*y as f32 - center.y).abs());
      dx <= RING_HALF
        && dy <= RING_HALF
        && (dx > BUTTON_HALF || dy > BUTTON_HALF)
        && after.get_pixel(*x, *y) != *pixel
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
    ("shuffle", BAR_SHUFFLE),
    ("queue", BAR_QUEUE),
    ("lyrics", BAR_LYRICS),
    ("audio", BAR_AUDIO),
    ("like", BAR_LIKE),
    ("mini-player", TOP_MINI_PLAYER),
    ("settings", SIDEBAR_SETTINGS),
  ];
  for (name, point) in targets {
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
    assert!(
      changed > noise + TOOLTIP_PIXELS,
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
}
