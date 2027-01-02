//! Headless driver of the real `App` UI: click, hover, keys, replies, one PNG per step and a text log.
//!
//! No window is opened. The view of the app is built into an `iced` `UserInterface` (the layer under
//! `iced_test::Simulator`) drawn by a headless wgpu renderer. Unlike the `Simulator`, the driver keeps the
//! `UserInterface` cache and the renderer between steps: widget state (focus ring, tooltip, scroll) survives,
//! which a fresh `Simulator` per step would lose, and the focus effects of `App::update` can be executed on it.
//! Every other effect is only logged: nothing touches the network, the audio device or the file system.

use iced::{Event, Point, Rectangle, Size, Theme, Vector, keyboard, mouse, window};
use iced_test::core::theme::Base;
use iced_test::core::widget::Id;
use iced_test::core::widget::operation::scrollable::{self, AbsoluteOffset};
use iced_test::core::widget::{Operation, operation};
use iced_test::core::{clipboard, renderer::Headless, renderer::Style};
use iced_test::renderer::Renderer;
use iced_test::runtime::user_interface::{Cache, UserInterface};
use iced_test::selector::{Bounded, Candidate, Selector, id};
use image::imageops::FilterType;
use riff_app::app::{App, Effect, Message, Playback};
use riff_app::i18n::I18n;
use riff_app::images::{Decoded, ImageKey, SIZE_CARD, SIZE_GRID, SIZE_HERO, SIZE_ROW, SIZE_TILE};
use riff_app::lyrics::state::SCROLL_ID;
use riff_app::motion;
use riff_app::settings::NativeSettings;
use riff_app::theme::fonts;
use riff_app::ui::{HomeRow, ListId, ReplyTag, UiMessage};
use riff_app::user_data::{Playlist, SongMixes, Track, UserData};
use riff_app::widgets::focus;
use riff_app::widgets::list_focus::{self, RowMark};
use riff_app::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use std::any::Any;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

type Ui<'a> = UserInterface<'a, Message, Theme, Renderer>;

/// Logical size of every scenario.
pub const SIZE: Size = Size::new(1920.0, 1080.0);
/// Render scale: one physical pixel per logical pixel. The drive does not need the sharpness of a high-DPI screen,
/// and the render time grows with the pixel count.
const SCALE: f32 = 1.0;
/// Size of the PNG of `snap` unless `RIFF_DRIVE_FULL=1` writes it at `SIZE`: a reader pays for every pixel.
const REDUCED: (u32, u32) = (960, 540);
/// Maximum redraw passes of a snapshot while the hover messages it produces still change the view.
const SETTLE_PASSES: usize = 4;
/// Maximum length of a message or effect in the log.
const LOG_WIDTH: usize = 200;
/// Maximum visible texts listed after a snapshot.
const LOG_TEXTS: usize = 60;
/// Maximum named widgets listed after a snapshot.
const LOG_NAMES: usize = 80;

/// One scenario at a time: the renderer, the fonts and `motion` preferences are process-wide.
static SERIAL: Mutex<()> = Mutex::new(());

pub struct Driver {
  pub app: App,
  /// Effects returned by `App::update` since `take_effects`, for assertions.
  effects: Vec<Effect>,
  cursor: Option<Point>,
  cache: Option<Cache>,
  renderer: Renderer,
  snaps: usize,
  /// `RIFF_DRIVE_FULL=1`: PNGs at `SIZE`.
  full: bool,
  /// Logical size of the window.
  size: Size,
  dir: PathBuf,
  log: fs::File,
  _serial: MutexGuard<'static, ()>,
}

impl Driver {
  /// Starts scenario `scenario` on `app`. Output: `$RIFF_DRIVE_DIR/<scenario>` or `target/ui-drive/<scenario>`.
  pub fn new(scenario: &str, mut app: App) -> Self {
    // A real window always tells its size: without it the layout assumes the default one.
    app.window.resized(SIZE);
    let serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let root = std::env::var_os("RIFF_DRIVE_DIR").map_or_else(
      || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-drive"),
      PathBuf::from,
    );
    let dir = root.join(scenario);
    fs::create_dir_all(&dir).expect("output directory");
    let dir = dir.canonicalize().expect("path of the output directory");
    // Only the files this driver writes: a stale `NN-name.png` of an older run would mislead the reader.
    for entry in fs::read_dir(&dir)
      .expect("reading the output directory")
      .flatten()
    {
      let path = entry.path();
      let ours = path.file_name().is_some_and(|name| name == "steps.txt")
        || path.extension().is_some_and(|ext| ext == "png");
      if ours {
        fs::remove_file(&path).expect("removing a previous output file");
      }
    }
    let log = fs::File::create(dir.join("steps.txt")).expect("creating steps.txt");
    let settings = iced::Settings {
      default_font: fonts::UI,
      fonts: fonts::bytes(),
      ..iced::Settings::default()
    };
    let renderer = new_renderer(settings);
    let mut driver = Self {
      app,
      effects: Vec::new(),
      cursor: None,
      cache: None,
      renderer,
      snaps: 0,
      full: std::env::var_os("RIFF_DRIVE_FULL").is_some_and(|value| value == "1"),
      size: SIZE,
      dir,
      log,
      _serial: serial,
    };
    driver.note(&format!(
      "scenario {scenario}, {}x{}, PNG {}",
      SIZE.width,
      SIZE.height,
      if driver.full { "full" } else { "reduced" }
    ));
    driver
  }

  /// Changes the size of the window, `SIZE` until then. `snap` keeps writing 960x540: use `snap_crop` afterwards.
  pub fn resize(&mut self, size: Size) {
    self.size = size;
    self.send(Message::WindowResized(size));
  }

  /// Folder of the PNGs and of the log.
  pub fn dir(&self) -> &std::path::Path {
    &self.dir
  }

  /// Effects returned by the app since the last call.
  pub fn take_effects(&mut self) -> Vec<Effect> {
    std::mem::take(&mut self.effects)
  }

  /// Clicks the center of the first widget matching `selector` (text, `widget::Id`, closure...).
  /// Fails the test, listing the selector, if nothing matches or the match is not visible.
  pub fn click<S>(&mut self, selector: S)
  where
    S: Selector + Send,
    S::Output: Bounded + Clone + Send + Sync + 'static,
  {
    let description = selector.description();
    let cursor = self.cursor_value();
    let (found, _) = self.run(cursor, |ui, renderer, _, _| {
      let mut operation = selector.find();
      ui.operate(renderer, &mut operation::black_box(&mut operation));
      match operation.finish() {
        operation::Outcome::Some(Some(target)) => Some(target),
        _ => None,
      }
    });
    let Some(target) = found else {
      self.note(&format!("click {description}: NOT FOUND"));
      panic!("click: selector not found: {description}");
    };
    let Some(bounds) = target.visible_bounds() else {
      self.note(&format!("click {description}: NOT VISIBLE"));
      panic!("click: selector found but not visible: {description}");
    };
    self.click_point(bounds.center(), &description);
  }

  /// Clicks the center of the widget named `name` (see `riff_app::ui_ids`).
  pub fn click_id(&mut self, name: &'static str) {
    self.click(id(name));
  }

  /// Visible bounds of the widget named `name`. Fails the test if there is none on screen.
  pub fn bounds(&mut self, name: &'static str) -> Rectangle {
    let cursor = self.cursor_value();
    let (found, _) = self.run(cursor, |ui, renderer, _, _| {
      let mut operation = id(name).find();
      ui.operate(renderer, &mut operation::black_box(&mut operation));
      match operation.finish() {
        operation::Outcome::Some(Some(target)) => target.visible_bounds(),
        _ => None,
      }
    });
    found.unwrap_or_else(|| {
      self.note(&format!("bounds of {name:?}: NOT VISIBLE"));
      panic!("no visible widget named {name:?}");
    })
  }

  /// Whole and visible bounds of the widget named `name`: equal when no scrollable cuts it.
  pub fn whole_and_visible(&mut self, name: &str) -> (Rectangle, Option<Rectangle>) {
    let cursor = self.cursor_value();
    let name = name.to_string();
    let (found, _) = self.run(cursor, |ui, renderer, _, _| {
      let mut operation = id(name.clone()).find();
      ui.operate(renderer, &mut operation::black_box(&mut operation));
      match operation.finish() {
        operation::Outcome::Some(Some(target)) => Some((target.bounds(), target.visible_bounds())),
        _ => None,
      }
    });
    found.unwrap_or_else(|| {
      self.note(&format!("bounds of {name:?}: NOT FOUND"));
      panic!("no widget named {name:?}");
    })
  }

  /// Center of the widget named `name`, to hover it.
  pub fn center(&mut self, name: &'static str) -> Point {
    self.bounds(name).center()
  }

  /// Clicks option `index` (0-based) of the `count` options of the open pick list named `list`.
  ///
  /// The options of a pick list are drawn by an overlay (`iced_widget::overlay::menu`) that reports no text to the
  /// widget operations: their place is computed from the bounds of the named list, as the menu lays itself out. It
  /// opens below the list when there is more room below than above, otherwise above; every option is
  /// `line height (1.3 x text size) + 2 x vertical padding` high, which are the settings dropdown metrics.
  pub fn pick(&mut self, list: &'static str, index: usize, count: usize) {
    use riff_app::theme::tokens::settings::{DROPDOWN_PADDING_Y, DROPDOWN_TEXT};
    assert!(index < count, "option {index} of {count}");
    let bounds = self.bounds(list);
    let option = DROPDOWN_TEXT * 1.3 + 2.0 * DROPDOWN_PADDING_Y;
    let (below, above) = (self.size.height - bounds.y - bounds.height, bounds.y);
    let height = (option * count as f32).min(below.max(above));
    let top = if below > above {
      bounds.y + bounds.height
    } else {
      bounds.y - height
    };
    let point = Point::new(bounds.center_x(), top + option * (index as f32 + 0.5));
    self.click_point(point, &format!("option {index} of {list:?}"));
  }

  /// Clicks the last widget showing exactly `label`: the topmost one when a modal or a page repeats a label
  /// (the `Home` of the page and the `Home` of the settings menu). Fails the test if none is visible.
  pub fn click_text(&mut self, label: &str) {
    let found = self
      .visible_texts()
      .into_iter()
      .rev()
      .find(|(content, _)| content == label);
    let Some((_, bounds)) = found else {
      self.note(&format!("click text {label:?}: NOT FOUND"));
      panic!("click_text: no visible text {label:?}");
    };
    self.click_point(bounds.center(), &format!("text {label:?}"));
  }

  /// Clicks the `index`-th (0-based, tree order) widget showing exactly `label`, for a label repeated on one page.
  pub fn click_text_nth(&mut self, label: &str, index: usize) {
    let found = self
      .visible_texts()
      .into_iter()
      .filter(|(content, _)| content == label)
      .nth(index);
    let Some((_, bounds)) = found else {
      self.note(&format!("click text {label:?} #{index}: NOT FOUND"));
      panic!("click_text_nth: no visible text {label:?} #{index}");
    };
    self.click_point(bounds.center(), &format!("text {label:?} #{index}"));
  }

  /// Right click on the last widget showing exactly `label`: opens its context menu.
  pub fn right_click_text(&mut self, label: &str) {
    let found = self
      .visible_texts()
      .into_iter()
      .rev()
      .find(|(content, _)| content == label);
    let Some((_, bounds)) = found else {
      self.note(&format!("right click text {label:?}: NOT FOUND"));
      panic!("right_click_text: no visible text {label:?}");
    };
    let what = format!("right, text {label:?}");
    self.press_point(bounds.center(), mouse::Button::Right, &what);
  }

  /// Right click at `point`, whatever is there.
  pub fn right_click(&mut self, point: Point) {
    self.press_point(point, mouse::Button::Right, "right");
  }

  /// Clicks the arrow `name` of a row of cards.
  pub fn turn_row(&mut self, name: &str) {
    self.click(id(name.to_string()));
    self.rest_row();
  }

  /// Lets a row of cards finish its page: the widget moves it on the real clock.
  pub fn rest_row(&mut self) {
    let end = Instant::now() + Duration::from_millis(600);
    while Instant::now() < end {
      self.settle();
      std::thread::sleep(Duration::from_millis(16));
    }
  }

  fn click_point(&mut self, point: Point, what: &str) {
    self.press_point(point, mouse::Button::Left, what);
  }

  fn press_point(&mut self, point: Point, button: mouse::Button, what: &str) {
    self.note(&format!("click {what} -> ({:.0}, {:.0})", point.x, point.y));
    self.cursor = Some(point);
    let events = [
      Event::Mouse(mouse::Event::CursorMoved { position: point }),
      Event::Mouse(mouse::Event::ButtonPressed(button)),
      Event::Mouse(mouse::Event::ButtonReleased(button)),
    ];
    self.feed(&events);
  }

  /// Moves the pointer: a real `CursorMoved`, so hover, tooltips and `ControlHover` react.
  pub fn hover(&mut self, point: Point) {
    self.note(&format!("hover ({:.0}, {:.0})", point.x, point.y));
    self.cursor = Some(point);
    self.feed(&[Event::Mouse(mouse::Event::CursorMoved { position: point })]);
  }

  /// Turns the wheel by `lines` at `point`, negative downwards.
  pub fn wheel(&mut self, point: Point, lines: f32) {
    self.note(&format!(
      "wheel {lines} at ({:.0}, {:.0})",
      point.x, point.y
    ));
    self.cursor = Some(point);
    self.feed(&[
      Event::Mouse(mouse::Event::CursorMoved { position: point }),
      Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: lines },
      }),
    ]);
  }

  /// The modifier keys held from now on, as the widgets and the app learn it.
  pub fn hold(&mut self, modifiers: keyboard::Modifiers) {
    self.note(&format!("hold {modifiers:?}"));
    self.feed(&[Event::Keyboard(keyboard::Event::ModifiersChanged(
      modifiers,
    ))]);
    self.send_quiet(Message::Ui(UiMessage::Modifiers(modifiers)));
  }

  /// Holds the left button down where the pointer is: with `hover` then `release`, a drag.
  pub fn press(&mut self) {
    self.note("button down");
    self.feed(&[Event::Mouse(mouse::Event::ButtonPressed(
      mouse::Button::Left,
    ))]);
  }

  pub fn release(&mut self) {
    self.note("button up");
    self.feed(&[Event::Mouse(mouse::Event::ButtonReleased(
      mouse::Button::Left,
    ))]);
  }

  /// Takes the pointer out of the window.
  pub fn leave(&mut self) {
    self.note("pointer leaves the window");
    self.cursor = None;
    self.feed(&[Event::Mouse(mouse::Event::CursorLeft)]);
  }

  /// Escape. The app reads it from a global keyboard subscription, which a bare `UserInterface` does not have:
  /// the driver sends the message that subscription maps the key to.
  pub fn escape(&mut self) {
    self.note("key Escape (global shortcut)");
    self.send_quiet(Message::Escape);
  }

  /// Tab (or Shift+Tab), same remark as `escape`. The resulting focus effect is executed on the live widget tree.
  pub fn tab(&mut self, back: bool) {
    self.note(if back {
      "key Shift+Tab (global shortcut)"
    } else {
      "key Tab (global shortcut)"
    });
    self.send_quiet(Message::FocusMove { back });
  }

  /// A real keystroke for the widgets; `text`: what it types. The app's global shortcuts, which read the keys no
  /// widget took, are not run. Returns whether a widget took it.
  pub fn key(&mut self, key: keyboard::Key, text: Option<&str>) -> bool {
    self.note(&format!("key {key:?}"));
    let event = Event::Keyboard(keyboard::Event::KeyPressed {
      modified_key: key.clone(),
      key,
      physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
      location: keyboard::Location::Standard,
      modifiers: keyboard::Modifiers::default(),
      text: text.map(Into::into),
      repeat: false,
    });
    self.feed(&[event])
  }

  /// A keystroke as the app receives it: the widgets first, then, if none took it, the global shortcuts
  /// (`app::window_event`), whose focus effects are executed. `key`: without its modifiers, `modified`: with them.
  /// Returns the message of the global shortcut.
  pub fn stroke(
    &mut self,
    key: keyboard::Key,
    modified: keyboard::Key,
    modifiers: keyboard::Modifiers,
  ) -> Option<Message> {
    self.note(&format!("stroke {modified:?} {modifiers:?}"));
    let text = match &modified {
      keyboard::Key::Character(text) if !modifiers.command() => Some(text.clone()),
      _ => None,
    };
    let event = Event::Keyboard(keyboard::Event::KeyPressed {
      key,
      modified_key: modified,
      physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
      location: keyboard::Location::Standard,
      modifiers,
      text,
      repeat: false,
    });
    let status = if self.feed(std::slice::from_ref(&event)) {
      iced::event::Status::Captured
    } else {
      iced::event::Status::Ignored
    };
    let message = riff_app::app::window_event(event, status, window::Id::unique());
    if let Some(message) = &message {
      self.send_quiet(message.clone());
    }
    self.settle();
    message
  }

  /// The redraws that follow an input in the app: a list tells of its focus, a scrolled page of its offset.
  fn settle(&mut self) {
    for _ in 0..SETTLE_PASSES {
      let cursor = self.cursor_value();
      let (_, messages) = self.run(cursor, |ui, renderer, cursor, messages| {
        let redraw = Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
        let _ = ui.update(&[redraw], cursor, renderer, &mut clipboard::Null, messages);
      });
      let settled = messages
        .iter()
        .all(|m| matches!(m, Message::AnimationFrame(_)));
      self.commit(messages);
      if settled {
        break;
      }
    }
  }

  /// Where the focused control is.
  pub fn focused_bounds(&mut self) -> Option<Rectangle> {
    let mut found = Found::default();
    self.query(&mut found);
    found.focused
  }

  /// Whether the row `index` of `list` is built and entirely inside the part of the `scrollable` `page` on screen.
  pub fn row_on_screen(&mut self, list: ListId, index: usize, page: &'static str) -> bool {
    let mut found = Found {
      row: Some(RowMark { list, index }),
      page: Some(Id::new(page)),
      ..Found::default()
    };
    self.query(&mut found);
    match (found.row_bounds, found.view) {
      (Some(row), Some((view, translation))) => {
        let top = row.y - translation.y;
        top >= view.y - 0.5 && top + row.height <= view.y + view.height + 0.5
      }
      _ => false,
    }
  }

  fn query(&mut self, found: &mut Found) {
    let cursor = self.cursor_value();
    self.run(cursor, |ui, renderer, _, _| ui.operate(renderer, found));
  }

  /// Injects a message by hand: a reply, an outcome or a result the real effect would have produced.
  pub fn send(&mut self, message: Message) {
    self.note("inject");
    self.send_quiet(message);
  }

  /// Moves the app clock (`App::now`) forward: hover fades, toasts and other time-driven changes progress.
  pub fn advance(&mut self, by: Duration) {
    self.note(&format!("advance {} ms", by.as_millis()));
    self.app.now += by;
    self.send_quiet(Message::AnimationFrame(self.app.now));
  }

  /// Turns on the animations a real start turns on, which the bench leaves off: hovers fade, panes slide.
  pub fn with_motion(&mut self) {
    self.note("motion on");
    let app = &mut self.app;
    app.theme_fade.enabled = true;
    app.view_motion.enabled = true;
    app.entry_motion.enabled = true;
    app.home_spinner.enabled = true;
    app.trending_spinner.enabled = true;
    app.bars_motion.enabled = true;
    app.artist_motion.enabled = true;
    app.overlay_motion.enabled = true;
    app.lyrics.tvk_motion.enabled = true;
    app.lyrics.panel_motion.enabled = true;
  }

  /// Lets `time` really pass, as in the window: one redraw every 16 ms, whose messages reach the app before the next
  /// one. The pointer stays where it is. Not after [`Driver::advance`]: a hover reads the real clock, which that one
  /// left behind. Returns what the redraws published.
  pub fn play(&mut self, time: Duration) -> Played {
    self.note(&format!("play {} ms", time.as_millis()));
    let mut played = Played::default();
    let end = Instant::now() + time;
    while Instant::now() < end {
      std::thread::sleep(FRAME);
      self.app.now = Instant::now();
      let cursor = self.cursor_value();
      let (_, messages) = self.run(cursor, |ui, renderer, cursor, messages| {
        let redraw = Event::Window(window::Event::RedrawRequested(Instant::now()));
        let _ = ui.update(&[redraw], cursor, renderer, &mut clipboard::Null, messages);
      });
      played.entered += messages
        .iter()
        .filter(|message| matches!(message, Message::Ui(UiMessage::ControlHover(_, true))))
        .count();
      self.commit(messages);
      if self.app.main_ticker() {
        played.still = Duration::ZERO;
      } else {
        played.still += FRAME;
      }
    }
    played
  }

  /// Draws the current view and writes `<NN>-<name>.png`: 960x540 (a reader pays for every pixel), or the logical
  /// size with `RIFF_DRIVE_FULL=1`. Returns the path.
  /// The pointer is where the last click or hover left it, so a tooltip or hover fade shows.
  pub fn snap(&mut self, name: &str) -> PathBuf {
    let started = Instant::now();
    let rgba = self.render();
    let full = full_image(rgba, self.size);
    let path = self.next_path(name);
    if self.full {
      full.save(&path).expect("writing the PNG");
    } else {
      image::imageops::resize(&full, REDUCED.0, REDUCED.1, FilterType::Triangle)
        .save(&path)
        .expect("writing the PNG");
    }
    self.note(&format!(
      "snap {} ({} ms)",
      path.display(),
      started.elapsed().as_millis()
    ));
    self.list_screen();
    println!("{}", path.display());
    path
  }

  /// Like `snap`, for one logical area `area` at full resolution: to read small text. Written as `<NN>-<name>.png`.
  pub fn snap_crop(&mut self, name: &str, area: Rectangle) -> PathBuf {
    let started = Instant::now();
    let rgba = self.render();
    let full = full_image(rgba, self.size);
    let x = ((area.x.max(0.0) * SCALE) as u32).min(full.width().saturating_sub(1));
    let y = ((area.y.max(0.0) * SCALE) as u32).min(full.height().saturating_sub(1));
    let width = ((area.width * SCALE) as u32).clamp(1, full.width() - x);
    let height = ((area.height * SCALE) as u32).clamp(1, full.height() - y);
    let path = self.next_path(name);
    image::imageops::crop_imm(&full, x, y, width, height)
      .to_image()
      .save(&path)
      .expect("writing the PNG");
    self.note(&format!(
      "snap {} crop ({x}, {y}, {width}x{height}) ({} ms)",
      path.display(),
      started.elapsed().as_millis()
    ));
    self.list_screen();
    println!("{}", path.display());
    path
  }

  fn next_path(&mut self, name: &str) -> PathBuf {
    self.snaps += 1;
    self.dir.join(format!("{:02}-{name}.png", self.snaps))
  }

  /// Draws the view until the hover messages it produces stop changing it. Returns the RGBA pixels.
  fn render(&mut self) -> Vec<u8> {
    let theme = self.app.theme.theme.clone();
    let physical = Size::new(
      (self.size.width * SCALE).round() as u32,
      (self.size.height * SCALE).round() as u32,
    );
    let mut rgba = Vec::new();
    for _ in 0..SETTLE_PASSES {
      // A row may have told it shows since the last pass: its covers are wanted from then on.
      fill_covers(&mut self.app);
      let cursor = self.cursor_value();
      let (shot, messages) = self.run(cursor, |ui, renderer, cursor, messages| {
        let redraw = Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
        let _ = ui.update(&[redraw], cursor, renderer, &mut clipboard::Null, messages);
        let base = theme.base();
        ui.draw(
          renderer,
          &theme,
          &Style {
            text_color: base.text_color,
          },
          cursor,
        );
        renderer.screenshot(physical, SCALE, base.background_color)
      });
      rgba = shot;
      // The app asks for animation frames while anything moves: those do not change what a new pass would draw.
      let settled = messages
        .iter()
        .all(|m| matches!(m, Message::AnimationFrame(_)));
      self.commit(messages);
      if settled {
        break;
      }
    }
    rgba
  }

  /// Logs the visible texts and the named widgets, with their logical bounds, after a snapshot.
  fn list_screen(&mut self) {
    let texts = self.visible_texts();
    let mut listing = String::new();
    // Tree order: what is drawn last (modal, menu, toast) comes last. Texts under a modal are listed too.
    let hidden = texts.len().saturating_sub(LOG_TEXTS);
    for (content, bounds) in texts.iter().skip(hidden) {
      let _ = writeln!(
        listing,
        "    text {:?} at ({:.0}, {:.0}, {:.0}x{:.0})",
        clip(content),
        bounds.x,
        bounds.y,
        bounds.width,
        bounds.height
      );
    }
    if hidden > 0 {
      let _ = writeln!(listing, "    ({hidden} earlier texts not listed)");
    }
    let names = self.visible_names();
    for (name, bounds) in names.iter().take(LOG_NAMES) {
      let _ = writeln!(
        listing,
        "    id {name:?} at ({:.0}, {:.0}, {:.0}x{:.0})",
        bounds.x, bounds.y, bounds.width, bounds.height
      );
    }
    if names.len() > LOG_NAMES {
      let _ = writeln!(
        listing,
        "    ({} more ids not listed)",
        names.len() - LOG_NAMES
      );
    }
    self.write_log(&listing);
  }

  /// Named widgets (`riff_app::ui_ids`) currently visible, with their logical bounds, in tree order.
  pub fn visible_names(&mut self) -> Vec<(String, Rectangle)> {
    let cursor = self.cursor_value();
    let (names, _) = self.run(cursor, |ui, renderer, _, _| {
      let selector = |candidate: Candidate<'_>| {
        let name = id_name(candidate.id()?)?;
        Some((name, candidate.visible_bounds()?))
      };
      let mut operation = selector.find_all();
      ui.operate(renderer, &mut operation::black_box(&mut operation));
      match operation.finish() {
        operation::Outcome::Some(found) => found,
        _ => Vec::new(),
      }
    });
    names
  }

  /// Rank (in tree order) of the focused control, if any.
  pub fn focused_ordinal(&mut self) -> Option<usize> {
    let (operation, slot) = focus::focused_ordinal();
    self.operate(operation);
    slot.lock().ok().and_then(|value| *value)
  }

  /// Texts (labels, icon glyphs) currently visible, with their logical bounds, in tree order.
  pub fn visible_texts(&mut self) -> Vec<(String, Rectangle)> {
    let cursor = self.cursor_value();
    let (texts, _) = self.run(cursor, |ui, renderer, _, _| {
      let selector = |candidate: Candidate<'_>| match candidate {
        Candidate::Text {
          content,
          visible_bounds: Some(bounds),
          ..
        } => Some((content.to_owned(), bounds)),
        _ => None,
      };
      let mut operation = selector.find_all();
      ui.operate(renderer, &mut operation::black_box(&mut operation));
      match operation.finish() {
        operation::Outcome::Some(found) => found,
        _ => Vec::new(),
      }
    });
    texts
  }

  fn cursor_value(&self) -> mouse::Cursor {
    self
      .cursor
      .map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available)
  }

  /// Builds the user interface of the current view on the persistent cache, runs `body` on it and keeps the cache.
  fn run<R>(
    &mut self,
    cursor: mouse::Cursor,
    body: impl FnOnce(&mut Ui<'_>, &mut Renderer, mouse::Cursor, &mut Vec<Message>) -> R,
  ) -> (R, Vec<Message>) {
    let cache = self.cache.take().unwrap_or_default();
    let mut ui = UserInterface::build(self.app.view(), self.size, cache, &mut self.renderer);
    let mut messages = Vec::new();
    let output = body(&mut ui, &mut self.renderer, cursor, &mut messages);
    self.cache = Some(ui.into_cache());
    (output, messages)
  }

  /// Delivers `events` one by one to the widgets, then gives the produced messages to the app.
  /// Returns whether a widget took one of the events.
  fn feed(&mut self, events: &[Event]) -> bool {
    let cursor = self.cursor_value();
    let (captured, messages) = self.run(cursor, |ui, renderer, cursor, messages| {
      let mut captured = false;
      for event in events {
        let (_, statuses) = ui.update(
          std::slice::from_ref(event),
          cursor,
          renderer,
          &mut clipboard::Null,
          messages,
        );
        captured |= statuses.contains(&iced::event::Status::Captured);
      }
      captured
    });
    self.commit(messages);
    captured
  }

  fn send_quiet(&mut self, message: Message) {
    self.commit(vec![message]);
  }

  /// Logs each message, gives it to `App::update`, logs the effects and executes the focus ones.
  fn commit(&mut self, messages: Vec<Message>) {
    for message in messages {
      // The frame clock is the driver's: a real `Instant` would make the animations depend on the machine speed.
      let message = match message {
        Message::AnimationFrame(_) => Message::AnimationFrame(self.app.now),
        other => other,
      };
      let line = clip(&format!("{message:?}"));
      // One line per frame would bury the log: frames are not listed.
      if !matches!(message, Message::AnimationFrame(_)) {
        self.write_log(&format!("  message {line}\n"));
      }
      let effects = self.app.update(message);
      for effect in effects {
        self.write_log(&format!("  effect  {}\n", clip(&format!("{effect:?}"))));
        self.execute(&effect);
        self.effects.push(effect);
      }
    }
  }

  /// Focus effects and the scrolling of the right column act on the live widget tree. The others (audio, network,
  /// file system) are never run.
  fn execute(&mut self, effect: &Effect) {
    match effect {
      Effect::LyricsScroll(y) => self.scroll_y(SCROLL_ID, *y),
      Effect::NextUpScroll(y) => self.scroll_y(ListId::Queue.scroll_id(), *y),
      Effect::ScrollPage(page, y) => {
        self.operate(scrollable::scroll_by(
          Id::new(page),
          AbsoluteOffset { x: 0.0, y: *y },
        ));
      }
      Effect::ShareLinesScroll(y) => {
        self.scroll_y(riff_app::screens::share_card::LINES_ID, *y);
      }
      Effect::SettingsTop => self.scroll_y(riff_app::screens::settings::PANE_ID, 0.0),
      Effect::FocusId(id) => self.operate(operation::focusable::focus(Id::new(id))),
      Effect::FocusList { list, key } => {
        self.operate(list_focus::focus_list(list.focus_id(), *key));
      }
      Effect::RevealRow(target) => self.operate(list_focus::reveal(*target)),
      Effect::SearchPanelScroll(y) => {
        self.scroll_y(riff_app::screens::search_panel::SCROLL_ID, *y);
      }
      Effect::FocusNext { in_overlay: false } => self.operate(focus::cycle_next()),
      Effect::FocusPrevious { in_overlay: false } => self.operate(focus::cycle_previous()),
      Effect::RestoreFocus(Some(ordinal)) => self.operate(focus::focus_nth(*ordinal)),
      Effect::Unfocus | Effect::RestoreFocus(None) => {
        self.operate(operation::focusable::unfocus::<()>());
      }
      _ => {}
    }
  }

  fn scroll_y(&mut self, id: &'static str, y: f32) {
    self.operate(scrollable::scroll_to(
      Id::new(id),
      AbsoluteOffset {
        x: None,
        y: Some(y),
      },
    ));
  }

  /// What the app does with `Effect::FocusOverlay`, run by hand: the first control of the dialog takes the focus.
  pub fn focus_overlay(&mut self) {
    use iced_test::core::widget::operation::focusable;
    self.note("focus the overlay");
    self.operate(focusable::unfocus());
    self.operate(operation::scope(
      riff_app::widgets::OVERLAY_ID.into(),
      focusable::focus_next(),
    ));
  }

  /// Runs a widget operation the way `iced_winit` does: an operation may chain a follow-up (`operation::then`).
  fn operate(&mut self, operation: impl Operation<()> + 'static) {
    let cursor = self.cursor_value();
    self.run(cursor, |ui, renderer, _, _| {
      let mut current: Option<Box<dyn Operation<()>>> = Some(Box::new(operation));
      while let Some(mut operation) = current.take() {
        ui.operate(renderer, operation.as_mut());
        if let operation::Outcome::Chain(next) = operation.finish() {
          current = Some(next);
        }
      }
    });
  }

  /// Scrolls a horizontal row, as a sideways wheel would.
  pub fn scroll_row(&mut self, row: HomeRow, x: f32) {
    self.note(&format!("scroll {} to {x}", row.scroll_id()));
    self.operate(scrollable::scroll_to(
      iced::widget::Id::new(row.scroll_id()),
      AbsoluteOffset {
        x: Some(x),
        y: None,
      },
    ));
    self.send_quiet(Message::Ui(UiMessage::HomeRowScrolled(row, x)));
  }

  /// Scrolls the page whose `scrollable` is named `id` down to `y`, as a wheel would.
  pub fn scroll_page(&mut self, id: &'static str, y: f32) {
    self.note(&format!("scroll {id} to {y}"));
    self.operate(scrollable::scroll_to(
      iced::widget::Id::new(id),
      AbsoluteOffset {
        x: None,
        y: Some(y),
      },
    ));
  }

  fn note(&mut self, text: &str) {
    self.write_log(&format!("{text}\n"));
  }

  fn write_log(&mut self, text: &str) {
    self
      .log
      .write_all(text.as_bytes())
      .expect("writing steps.txt");
  }
}

/// One image of [`Driver::play`].
const FRAME: Duration = Duration::from_millis(16);

/// What the redraws of [`Driver::play`] published.
#[derive(Debug, Default)]
pub struct Played {
  /// Buttons the pointer entered.
  pub entered: usize,
  /// How long, up to the end, no image was asked for.
  pub still: Duration,
}

/// What [`Driver::query`] reads from the widget tree.
#[derive(Default)]
struct Found {
  row: Option<RowMark>,
  page: Option<Id>,
  focused: Option<Rectangle>,
  row_bounds: Option<Rectangle>,
  view: Option<(Rectangle, Vector)>,
}

impl Operation<()> for Found {
  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
    operate(self);
  }

  fn focusable(
    &mut self,
    _id: Option<&Id>,
    bounds: Rectangle,
    state: &mut dyn operation::Focusable,
  ) {
    if state.is_focused() {
      self.focused = Some(bounds);
    }
  }

  fn custom(&mut self, _id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
    if self.row.is_some() && state.downcast_ref::<RowMark>() == self.row.as_ref() {
      self.row_bounds = Some(bounds);
    }
  }

  fn scrollable(
    &mut self,
    id: Option<&Id>,
    bounds: Rectangle,
    _content_bounds: Rectangle,
    translation: Vector,
    _state: &mut dyn operation::Scrollable,
  ) {
    if id.is_some() && id == self.page.as_ref() {
      self.view = Some((bounds, translation));
    }
  }
}

/// Name of a custom `widget::Id` (`Id(Custom("bar-shuffle"))` in `Debug`); `None` for a unique one.
fn id_name(id: &Id) -> Option<String> {
  let debug = format!("{id:?}");
  let name = debug.strip_prefix("Id(Custom(\"")?.strip_suffix("\"))")?;
  Some(name.to_string())
}

fn full_image(rgba: Vec<u8>, size: Size) -> image::RgbaImage {
  image::RgbaImage::from_raw(
    (size.width * SCALE).round() as u32,
    (size.height * SCALE).round() as u32,
    rgba,
  )
  .expect("screenshot size matches its pixels")
}

/// Truncates a log line to `LOG_WIDTH` characters.
fn clip(text: &str) -> String {
  let mut chars = text.chars();
  let head: String = chars.by_ref().take(LOG_WIDTH).collect();
  if chars.next().is_some() {
    format!("{head}...")
  } else {
    head
  }
}

fn new_renderer(settings: iced::Settings) -> Renderer {
  for font in settings.fonts {
    iced_test::renderer::graphics::text::font_system()
      .write()
      .expect("font system")
      .load_font(font);
  }
  let backend = std::env::var("ICED_TEST_BACKEND").ok();
  iced_test::futures::futures::executor::block_on(<Renderer as Headless>::new(
    settings.default_font,
    settings.default_text_size,
    backend.as_deref(),
  ))
  .expect("headless renderer")
}

/// Address of the covers a scenario fills itself, with the pixels it wants to see.
pub const REAL_COVERS: &str = "https://i.ytimg.com/";

/// Fills the cover cache with gradients for the images the screen requests (no network).
fn fill_covers(app: &mut App) {
  let mut keys = app.wanted_images();
  if let Some(url) = app.player.current.as_ref().and_then(|t| t.cover.clone()) {
    for size in [SIZE_ROW, SIZE_TILE, SIZE_GRID, SIZE_CARD, SIZE_HERO] {
      keys.push(ImageKey {
        url: url.clone(),
        size,
      });
    }
  }
  for key in keys {
    // A scenario that put its own image under this address keeps it.
    if key.url.starts_with(REAL_COVERS) {
      continue;
    }
    let decoded = gradient(&key);
    app.images.insert(key, decoded);
  }
}

fn gradient(key: &ImageKey) -> Decoded {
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

const TITLES: [&str; 6] = [
  "Midnight City",
  "Blinding Lights",
  "Nuvole Bianche",
  "Take Five",
  "Clair de Lune",
  "Digital Love",
];
const ARTISTS: [&str; 4] = ["M83", "The Weeknd", "Ludovico Einaudi", "Dave Brubeck"];

fn track(n: usize) -> Track {
  Track {
    id: Some(format!("track-{n}")),
    title: Some(format!(
      "{} {}",
      TITLES[n % TITLES.len()],
      n / TITLES.len() + 1
    )),
    artist: Some(ARTISTS[n % ARTISTS.len()].to_string()),
    album: Some("Bench album".to_string()),
    duration: Some(150.0 + (n * 17 % 120) as f64),
    cover: Some(format!("https://covers.invalid/{}.jpg", n % 8)),
    thumbnail: Some(format!("https://covers.invalid/{}.jpg", n % 8)),
    url: Some(format!("https://exemple.invalid/track-{n}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

fn tracks(range: std::ops::Range<usize>) -> Vec<Track> {
  range.map(track).collect()
}

fn lrc() -> String {
  [
    "Seven teaspoons are asleep inside the blue drawer",
    "My umbrella counts the clouds above the bakery",
    "Paint the staircase yellow, then invite the neighbours",
    "Two snails are late for the train",
    "Fold the map until the lake is dry",
    "The kettle hums a tune about its lid",
  ]
  .iter()
  .enumerate()
  .map(|(i, text)| {
    format!(
      "[{:02}:{:02}.00]{text}",
      (90 + i * 6) / 60,
      (90 + i * 6) % 60
    )
  })
  .collect::<Vec<_>>()
  .join("\n")
}

/// Deterministic app of the scenarios: fake data, a track halfway through its playback, the lyrics panel closed.
/// Same essentials as `base_app` of `ui_snapshots.rs`.
pub fn drive_app() -> App {
  motion::inject_system_preference(Some(false));
  let data = UserData {
    favorites: tracks(0..24),
    playlists: vec![
      Playlist {
        id: Some("pl-1".to_string()),
        name: Some("Night road".to_string()),
        tracks: tracks(0..14),
        ..Playlist::default()
      },
      Playlist {
        id: Some("pl-2".to_string()),
        name: Some("Concentration".to_string()),
        tracks: tracks(8..20),
        ..Playlist::default()
      },
    ],
    history: tracks(6..18),
    song_mixes: Some(SongMixes {
      tracks: tracks(4..16),
      ..SongMixes::default()
    }),
    volume: 0.7,
    ..UserData::default()
  };
  let settings = NativeSettings {
    theme_accent: "#7342D7".to_string(),
    theme_brightness: 66,
    ..NativeSettings::default()
  };
  let mut app =
    App::new(PersistedWindowState::default(), settings, I18n::default()).with_data(data);
  // The spinner shape comes from the clock otherwise; a fixed seed keeps the renders reproducible.
  app.spinner_seed = 1;
  app.ui.home.trending = tracks(16..24);
  app.ui.home.started = true;
  app.player.queue = tracks(0..12);
  app.player.index = Some(0);
  app.player.current = Some(track(0));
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
  app.playbar_motion = Default::default();
  app
}
