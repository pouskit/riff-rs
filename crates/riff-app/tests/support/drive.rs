//! Headless driver of the real `App` UI: click, hover, keys, replies, one PNG per step and a text log.
//!
//! No window is opened. The view of the app is built into an `iced` `UserInterface` (the layer under
//! `iced_test::Simulator`) drawn by a headless wgpu renderer. Unlike the `Simulator`, the driver keeps the
//! `UserInterface` cache and the renderer between steps: widget state (focus ring, tooltip, scroll) survives,
//! which a fresh `Simulator` per step would lose, and the focus effects of `App::update` can be executed on it.
//! Every other effect is only logged: nothing touches the network, the audio device or the file system.

use iced::{Event, Point, Rectangle, Size, Theme, mouse, window};
use iced_test::core::theme::Base;
use iced_test::core::widget::{Operation, operation};
use iced_test::core::{clipboard, renderer::Headless, renderer::Style};
use iced_test::renderer::Renderer;
use iced_test::runtime::user_interface::{Cache, UserInterface};
use iced_test::selector::{Bounded, Candidate, Selector};
use image::imageops::FilterType;
use riff_app::app::{App, Effect, Message, Playback};
use riff_app::i18n::I18n;
use riff_app::images::{Decoded, ImageKey, SIZE_CARD, SIZE_HERO, SIZE_ROW};
use riff_app::motion;
use riff_app::settings::NativeSettings;
use riff_app::theme::fonts;
use riff_app::ui::{ReplyTag, UiMessage};
use riff_app::user_data::{Playlist, Track, UserData};
use riff_app::widgets::focus;
use riff_app::window::PersistedWindowState;
use riff_audio::Event as AudioEvent;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

type Ui<'a> = UserInterface<'a, Message, Theme, Renderer>;

/// Logical size of every scenario.
pub const SIZE: Size = Size::new(1920.0, 1080.0);
/// The simulator renders at scale 2.
const SCALE: f32 = 2.0;
/// Maximum redraw passes of a snapshot while the hover messages it produces still change the view.
const SETTLE_PASSES: usize = 4;
/// Maximum length of a message or effect in the log.
const LOG_WIDTH: usize = 200;
/// Maximum visible texts listed after a snapshot.
const LOG_TEXTS: usize = 60;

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
  dir: PathBuf,
  log: fs::File,
  _serial: MutexGuard<'static, ()>,
}

impl Driver {
  /// Starts scenario `scenario` on `app`. Output: `$RIFF_DRIVE_DIR/<scenario>` or `target/ui-drive/<scenario>`.
  pub fn new(scenario: &str, app: App) -> Self {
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
      dir,
      log,
      _serial: serial,
    };
    driver.note(&format!(
      "scenario {scenario}, {}x{}",
      SIZE.width, SIZE.height
    ));
    driver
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

  /// Clicks at a logical position.
  pub fn click_at(&mut self, point: Point) {
    self.click_point(point, &format!("at {point:?}"));
  }

  fn click_point(&mut self, point: Point, what: &str) {
    self.note(&format!("click {what} -> ({:.0}, {:.0})", point.x, point.y));
    self.cursor = Some(point);
    let events = [
      Event::Mouse(mouse::Event::CursorMoved { position: point }),
      Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
      Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
    ];
    self.feed(&events);
  }

  /// Moves the pointer: a real `CursorMoved`, so hover, tooltips and `ControlHover` react.
  pub fn hover(&mut self, point: Point) {
    self.note(&format!("hover ({:.0}, {:.0})", point.x, point.y));
    self.cursor = Some(point);
    self.feed(&[Event::Mouse(mouse::Event::CursorMoved { position: point })]);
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

  /// Draws the current view and writes `<NN>-<name>.png` at the logical size. Returns the path.
  /// The pointer is where the last click or hover left it, so a tooltip or hover fade shows.
  pub fn snap(&mut self, name: &str) -> PathBuf {
    fill_covers(&mut self.app);
    let theme = self.app.theme.theme.clone();
    let physical = Size::new(
      (SIZE.width * SCALE).round() as u32,
      (SIZE.height * SCALE).round() as u32,
    );
    let mut rgba = Vec::new();
    for _ in 0..SETTLE_PASSES {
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
    self.snaps += 1;
    let path = self.dir.join(format!("{:02}-{name}.png", self.snaps));
    let full = image::RgbaImage::from_raw(physical.width, physical.height, rgba)
      .expect("screenshot size matches its pixels");
    image::imageops::resize(
      &full,
      SIZE.width as u32,
      SIZE.height as u32,
      FilterType::Lanczos3,
    )
    .save(&path)
    .expect("writing the PNG");
    self.note(&format!("snap {}", path.display()));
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
    self.write_log(&listing);
    println!("{}", path.display());
    path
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
    let mut ui = UserInterface::build(self.app.view(), SIZE, cache, &mut self.renderer);
    let mut messages = Vec::new();
    let output = body(&mut ui, &mut self.renderer, cursor, &mut messages);
    self.cache = Some(ui.into_cache());
    (output, messages)
  }

  /// Delivers `events` one by one to the widgets, then gives the produced messages to the app.
  fn feed(&mut self, events: &[Event]) {
    let cursor = self.cursor_value();
    let (_, messages) = self.run(cursor, |ui, renderer, cursor, messages| {
      for event in events {
        let _ = ui.update(
          std::slice::from_ref(event),
          cursor,
          renderer,
          &mut clipboard::Null,
          messages,
        );
      }
    });
    self.commit(messages);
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

  /// Focus effects act on the live widget tree. The others (audio, network, file system) are never run.
  fn execute(&mut self, effect: &Effect) {
    match effect {
      Effect::FocusNext { in_overlay: false } => self.operate(focus::cycle_next()),
      Effect::FocusPrevious { in_overlay: false } => self.operate(focus::cycle_previous()),
      Effect::RestoreFocus(Some(ordinal)) => self.operate(focus::focus_nth(*ordinal)),
      Effect::Unfocus | Effect::RestoreFocus(None) => {
        self.operate(operation::focusable::unfocus::<()>());
      }
      _ => {}
    }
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

/// Fills the cover cache with gradients for the images the screen requests (no network).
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
    "Waiting in a car, waiting for a ride in the dark",
    "The night city grows, look at the horizon glow",
    "Drive until we feel alive, the lights are in our eyes",
    "Streets are empty, the radio is low",
    "Take me where the neon rivers flow",
    "Hold on to the moment, never let it go",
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
  // The spinner shape comes from the clock otherwise; a pinned clock keeps the renders reproducible.
  app.spinner_seed = 1;
  app.visuals.pinned_clock = true;
  app.ui.home.wave = tracks(4..16);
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
  app.lyrics.panel_open = false;
  app.playbar_motion = Default::default();
  app
}
