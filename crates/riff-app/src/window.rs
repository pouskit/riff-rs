//! Title bar, grips and `window-state.json`.

use crate::i18n::I18n;
use crate::screens::chrome::{tip, tips};
use crate::theme::icons;
use crate::widgets::button::icon_flat;
use iced::widget::{column, container, mouse_area, row, space, stack};
use iced::window::{self, Direction};
use iced::{Element, Fill, Length, Point, Size, mouse};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

pub const MIN_WIDTH: u32 = 800;
pub const MIN_HEIGHT: u32 = 540;
/// Floor of the minimum size on a tiny screen.
const SMALLEST_MIN: Size = Size::new(640.0, 420.0);
/// Height the task bar takes from the screen.
const TASK_BAR_HEIGHT: f32 = 48.0;
const GRIP: f32 = 6.0;
pub const BAR_HEIGHT: f32 = 36.0;
pub const BAR_BUTTON_WIDTH: f32 = 32.0;
/// Ends of the title bar that do not count as a hold on the window, in physical pixels.
const TITLE_BAR_EDGE: i32 = 80;
/// Position Windows gives a minimized window.
pub const MINIMIZED_POSITION: f32 = -30000.0;
/// Compact window mode (`toggle-mini-window` in Riff): size on entry and minimum.
pub const MINI_SIZE: Size = Size::new(380.0, 160.0);
pub const MINI_MIN: Size = Size::new(280.0, 115.0);
/// Mini lyrics (`set-mini-lyrics`, `main.js:1274-1297`): minimum and minimum height with lyrics.
pub const MINI_LYRICS_MIN: Size = Size::new(320.0, 240.0);
pub const MINI_LYRICS_HEIGHT: f32 = 360.0;
/// Lyrics removed: minimum from `main.js:1291` and fallback height when the previous one is unknown.
pub const MINI_PLAIN_MIN: Size = Size::new(320.0, 140.0);
pub const MINI_PLAIN_HEIGHT: f32 = 160.0;
/// Span after a `maximized?` question during which further changes are gathered into one check.
/// On macOS the question itself resizes an undecorated window: asking on every change never ends.
pub const MAXIMIZED_QUERY_DELAY: Duration = Duration::from_millis(300);
/// Largest share of the screen the window takes at first launch.
const FIRST_LAUNCH_SCREEN_SHARE: f32 = 0.9;
const _: () = assert!(
  MINI_SIZE.width >= MINI_MIN.width
    && MINI_SIZE.height >= MINI_MIN.height
    && MINI_MIN.width < MIN_WIDTH as f32
    && MINI_MIN.height < MIN_HEIGHT as f32
);

/// Minimum size of the main window on a screen of this size, logical with the interface scale: 800 x 540, less when
/// the screen above the task bar is smaller, never under 640 x 420.
#[must_use]
pub fn min_size(screen: Option<Size>) -> Size {
  let usual = Size::new(MIN_WIDTH as f32, MIN_HEIGHT as f32);
  screen.map_or(usual, |screen| {
    Size::new(
      screen.width.clamp(SMALLEST_MIN.width, usual.width),
      (screen.height - TASK_BAR_HEIGHT).clamp(SMALLEST_MIN.height, usual.height),
    )
  })
}

fn at_least_minimum(size: Size, minimum: Size) -> Size {
  Size::new(
    size.width.max(minimum.width),
    size.height.max(minimum.height),
  )
}

/// Window bounds in physical pixels, the unit of the file written by Riff (Tauri).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
  pub x: i32,
  pub y: i32,
  pub width: u32,
  pub height: u32,
}

impl Default for WindowBounds {
  fn default() -> Self {
    Self {
      x: 100,
      y: 80,
      width: 1280,
      height: 800,
    }
  }
}

impl WindowBounds {
  #[must_use]
  pub fn from_logical(position: Point, size: Size, scale: f32, minimum: Size) -> Self {
    let size = at_least_minimum(size, minimum);
    Self {
      x: (position.x * scale).round() as i32,
      y: (position.y * scale).round() as i32,
      width: (size.width * scale).round() as u32,
      height: (size.height * scale).round() as u32,
    }
  }

  /// `[left, top, right, bottom]` of what must be on a screen for the window to be moved by hand: the title bar,
  /// without its edges.
  #[must_use]
  pub fn title_bar(self) -> [i32; 4] {
    let width = i32::try_from(self.width).unwrap_or(i32::MAX);
    let edge = TITLE_BAR_EDGE.min(width / 4);
    let left = self.x.saturating_add(edge);
    [
      left,
      self.y.saturating_add(GRIP as i32),
      left.max(self.x.saturating_add(width).saturating_sub(edge)),
      self.y.saturating_add(BAR_HEIGHT as i32),
    ]
  }

  /// Centered in `area`, reduced to fit.
  #[must_use]
  pub fn moved_into(self, area: Self) -> Self {
    let (width, height) = (self.width.min(area.width), self.height.min(area.height));
    let centered = |start: i32, room: u32| start.saturating_add_unsigned(room / 2);
    Self {
      x: centered(area.x, area.width - width),
      y: centered(area.y, area.height - height),
      width,
      height,
    }
  }

  #[must_use]
  pub fn to_logical(self, scale: f32) -> (Point, Size) {
    (
      Point::new(self.x as f32 / scale, self.y as f32 / scale),
      Size::new(self.width as f32 / scale, self.height as f32 / scale),
    )
  }

  /// Logical position and size to give back to the main window, never under its minimum:
  /// macOS does not apply `min_size` to a requested size.
  fn restored(self, scale: f32, minimum: Size) -> (Point, Size) {
    let (position, size) = self.to_logical(scale);
    (position, at_least_minimum(size, minimum))
  }
}

/// Content of `window-state.json`, compatible with Riff (Tauri) in both directions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PersistedWindowState {
  pub bounds: WindowBounds,
  #[serde(rename = "isMaximized", default)]
  pub is_maximized: bool,
  #[serde(rename = "isFullScreen", default)]
  pub is_full_screen: bool,
}

impl PersistedWindowState {
  /// Reads the file. Missing or corrupt: `None`.
  #[must_use]
  pub fn read(path: &Path) -> Option<Self> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
  }

  /// Writes the file without ever leaving a half-written file.
  ///
  /// # Errors
  /// File system error.
  pub fn write(&self, path: &Path) -> std::io::Result<()> {
    riff_core::persist::write_atomic(path, serde_json::to_string_pretty(self)?.as_bytes())
  }

  /// Opening settings. The scale is known only once the window is created: see [`WindowTracker::rescale_for_restore`].
  #[must_use]
  pub fn settings(&self) -> window::Settings {
    let (position, size) = self.bounds.restored(1.0, min_size(None));
    window::Settings {
      size,
      position: window::Position::Specific(position),
      maximized: self.is_maximized,
      fullscreen: self.is_full_screen,
      min_size: Some(min_size(None)),
      decorations: false,
      exit_on_close_request: false,
      #[cfg(windows)]
      platform_specific: window::settings::PlatformSpecific {
        undecorated_shadow: true,
        ..Default::default()
      },
      ..window::Settings::default()
    }
  }
}

/// States of a window created hidden, applied at its first appearance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeferredMode {
  pub maximized: bool,
  pub fullscreen: bool,
  /// The mini lyrics window wanted by the settings, not yet open.
  pub mini_lyrics: bool,
}

/// Settings of a window born hidden (`--tray` launch). Maximized or full screen from creation, Windows
/// would show it for an instant: these two states are set aside and applied by [`DeferredMode`] at first appearance.
pub fn hide_at_creation(settings: &mut window::Settings) -> DeferredMode {
  settings.visible = false;
  DeferredMode {
    maximized: std::mem::take(&mut settings.maximized),
    fullscreen: std::mem::take(&mut settings.fullscreen),
    mini_lyrics: false,
  }
}

/// What to do with the question `is the window maximized?` after a move or a resize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaximizedQuery {
  Ask,
  CheckAfter(Duration),
  Skip,
}

/// Position, size and scale the question was asked for.
type Placement = (Option<Point>, Option<Size>, Option<f32>);

/// Tracks the window: keeps the last bounds of the window that is neither maximized nor minimized.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowTracker {
  pub saved: PersistedWindowState,
  pub scale: Option<f32>,
  pub position: Option<Point>,
  pub size: Option<Size>,
  /// Last non-zero size: Windows reports 0x0 when minimized, the layout must not depend on it.
  pub visible_size: Option<Size>,
  pub is_maximized: bool,
  pub main_hidden: bool,
  /// Bounds from before compact mode; `Some` while the window is compact.
  pub mini: Option<PreMini>,
  /// `body.mini-lyrics-on`: lyrics are shown in the compact window.
  pub mini_lyrics: bool,
  /// `preMiniLyricsH`: height from before the lyrics opened.
  pub mini_lyrics_restore: Option<f32>,
  /// No readable `window-state.json`: the default size is a logical one, fitted to the screen.
  pub first_launch: bool,
  /// Screen of the window, once asked: a small one lowers the minimum size.
  screen: Option<Size>,
  /// Interface scale, when it is not 1: a larger interface leaves less room on the same screen.
  pub ui_scale: Option<f32>,
  /// Bounds of the file as read at launch, or those a reopened window starts with.
  launch: WindowBounds,
  /// The window took the place of one closed in the notification area: the startup is over.
  pub reopened: bool,
  /// Refresh rate of the screen of the window, in hertz, and when it was read.
  screen_hz: (Option<f32>, Option<Instant>),
  /// Last `maximized?` question: what it was asked for, and when.
  asked: Option<(Placement, Instant)>,
  check_pending: bool,
}

/// Time between two reads of the refresh rate of the screen.
const SCREEN_RATE_EVERY: Duration = Duration::from_secs(5);

/// What compact mode must restore.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreMini {
  pub bounds: WindowBounds,
  pub is_maximized: bool,
}

impl WindowTracker {
  #[must_use]
  pub fn new(saved: PersistedWindowState) -> Self {
    Self {
      saved,
      is_maximized: saved.is_maximized,
      launch: saved.bounds,
      ..Self::default()
    }
  }

  /// Minimum size of the main window on its screen.
  #[must_use]
  pub fn minimum(&self) -> Size {
    min_size(self.room(self.screen))
  }

  /// What a screen holds of the interface at its scale.
  fn room(&self, screen: Option<Size>) -> Option<Size> {
    screen.map(|screen| screen * (1.0 / self.ui_scale.unwrap_or(1.0)))
  }

  /// The screen is known. Returns the bounds of the file to apply again: saved under the usual minimum on a small
  /// screen, they were enlarged at creation, before the screen was known.
  pub fn screen_known(&mut self, screen: Option<Size>) -> Option<(Point, Size)> {
    self.screen = screen;
    if self.first_launch || self.saved.is_maximized || self.saved.is_full_screen {
      return None;
    }
    let scale = self.scale.unwrap_or(1.0);
    let bounds = self.launch.restored(scale, self.minimum());
    (bounds != self.launch.restored(scale, min_size(None))).then_some(bounds)
  }

  /// The rate is read again from time to time: the window may have changed screens, and the screen of rate.
  #[must_use]
  pub fn screen_rate_due(&self, at: Instant) -> bool {
    self
      .screen_hz
      .1
      .is_none_or(|read| at.saturating_duration_since(read) >= SCREEN_RATE_EVERY)
  }

  pub fn screen_rate_known(&mut self, hz: Option<f32>, at: Instant) {
    self.screen_hz = (hz, Some(at));
  }

  #[must_use]
  pub fn screen_hz(&self) -> Option<f32> {
    self.screen_hz.0
  }

  pub fn moved(&mut self, position: Point) {
    self.position = Some(position);
  }

  pub fn resized(&mut self, size: Size) {
    self.size = Some(size);
    if size.width > 0.0 && size.height > 0.0 {
      self.visible_size = Some(size);
    }
  }

  /// Size that drives the layout: the received size, except 0x0 (minimized window) where the last visible size stays.
  #[must_use]
  pub fn layout_size(&self) -> Option<Size> {
    self
      .size
      .filter(|size| size.width > 0.0 && size.height > 0.0)
      .or(self.visible_size)
  }

  fn current_bounds(&self) -> Option<WindowBounds> {
    let (position, size, scale) = (self.position?, self.size?, self.scale?);
    let visible = position.x > MINIMIZED_POSITION && size.width > 0.0 && size.height > 0.0;
    visible.then(|| WindowBounds::from_logical(position, size, scale, self.minimum()))
  }

  fn placement(&self) -> Placement {
    (self.position, self.size, self.scale)
  }

  /// To call after a move or a resize. A placement already asked about is not asked again, and the changes
  /// that follow a question within [`MAXIMIZED_QUERY_DELAY`] share one check at its end.
  pub fn maximized_query(&mut self, now: Instant) -> MaximizedQuery {
    let placement = self.placement();
    if self.check_pending || self.asked.is_some_and(|(asked, _)| asked == placement) {
      return MaximizedQuery::Skip;
    }
    let wait = self
      .asked
      .and_then(|(_, at)| MAXIMIZED_QUERY_DELAY.checked_sub(now.saturating_duration_since(at)));
    match wait {
      Some(wait) if !wait.is_zero() => {
        self.check_pending = true;
        MaximizedQuery::CheckAfter(wait)
      }
      _ => {
        self.asked = Some((placement, now));
        MaximizedQuery::Ask
      }
    }
  }

  /// End of the delay. True if the question is to be asked: the window did not come back where it was.
  pub fn maximized_check(&mut self, now: Instant) -> bool {
    self.check_pending = false;
    let placement = self.placement();
    if self.asked.is_some_and(|(asked, _)| asked == placement) {
      // The answer may have landed on a passing size: the saved bounds follow the one that stayed.
      self.maximized_state(self.is_maximized);
      return false;
    }
    self.asked = Some((placement, now));
    true
  }

  /// Logical position and size of the first launch: the default size, reduced to fit a smaller screen and centered.
  pub fn first_launch_bounds(&mut self, screen: Option<Size>) -> (Point, Size) {
    let (mut position, mut size) = WindowBounds::default().to_logical(1.0);
    let ui = self.ui_scale.unwrap_or(1.0);
    let minimum = min_size(self.room(screen));
    if let Some(screen) = self.room(screen) {
      size.width = size.width.min(screen.width * FIRST_LAUNCH_SCREEN_SHARE);
      size.height = size.height.min(screen.height * FIRST_LAUNCH_SCREEN_SHARE);
      size = at_least_minimum(size, minimum);
      position = Point::new(
        ((screen.width - size.width) * ui / 2.0).max(0.0),
        ((screen.height - size.height) * ui / 2.0).max(0.0),
      );
    }
    let scale = self.scale.unwrap_or(1.0);
    self.saved.bounds = WindowBounds::from_logical(position, size, scale, minimum);
    (position, size)
  }

  /// Answer to the question `is the window maximized?` asked after a move or a resize.
  pub fn maximized_state(&mut self, is_maximized: bool) {
    if self.mini.is_some() {
      return;
    }
    self.is_maximized = is_maximized;
    if !is_maximized && let Some(bounds) = self.current_bounds() {
      self.saved.bounds = bounds;
    }
  }

  /// The window closes in the notification area: `saved` is what the next one starts with. `deferred`: what this one,
  /// born hidden, had not applied yet.
  pub fn leave(&mut self, deferred: DeferredMode) {
    self.saved = self.closing_state(self.is_maximized || deferred.maximized, deferred.fullscreen);
    self.is_maximized = self.saved.is_maximized;
    self.launch = self.saved.bounds;
    self.first_launch = false;
    self.reopened = true;
  }

  /// State to write on close.
  #[must_use]
  pub fn closing_state(&self, is_maximized: bool, is_full_screen: bool) -> PersistedWindowState {
    if let Some(before) = self.mini {
      return PersistedWindowState {
        bounds: before.bounds,
        is_maximized: before.is_maximized,
        is_full_screen: false,
      };
    }
    let bounds = if is_maximized || is_full_screen {
      None
    } else {
      self.current_bounds()
    };
    PersistedWindowState {
      bounds: bounds.unwrap_or(self.saved.bounds),
      is_maximized,
      is_full_screen,
    }
  }

  /// Enters compact mode keeping the current bounds (those from before maximizing if the window is maximized).
  /// False if the mode is already active.
  pub fn enter_mini(&mut self) -> bool {
    if self.mini.is_some() {
      return false;
    }
    let bounds = if self.is_maximized {
      self.saved.bounds
    } else {
      self.current_bounds().unwrap_or(self.saved.bounds)
    };
    self.mini = Some(PreMini {
      bounds,
      is_maximized: self.is_maximized,
    });
    true
  }

  /// Leaves compact mode. Returns the logical position and size to restore, and whether the window was maximized.
  pub fn leave_mini(&mut self) -> Option<(Point, Size, bool)> {
    let before = self.mini.take()?;
    self.mini_lyrics_restore = None;
    let (position, size) = before
      .bounds
      .restored(self.scale.unwrap_or(1.0), self.minimum());
    self.saved.bounds = before.bounds;
    self.is_maximized = before.is_maximized;
    Some((position, size, before.is_maximized))
  }

  /// Shows or hides the lyrics in compact mode. Returns the minimum size and the size to apply (`set-mini-lyrics`).
  /// `None` outside compact mode.
  pub fn toggle_mini_lyrics(&mut self) -> Option<(Size, Size)> {
    self.mini?;
    self.mini_lyrics = !self.mini_lyrics;
    Some(self.mini_lyrics_bounds(self.size.unwrap_or(MINI_SIZE)))
  }

  /// Compact mode size depending on the lyrics state, from the window size `size`: Riff keeps the width,
  /// and returns the height from before the lyrics.
  pub fn mini_lyrics_bounds(&mut self, size: Size) -> (Size, Size) {
    if self.mini_lyrics {
      self.mini_lyrics_restore.get_or_insert(size.height);
      let height = size.height.max(MINI_LYRICS_HEIGHT);
      (MINI_LYRICS_MIN, Size::new(size.width, height))
    } else {
      let height = self.mini_lyrics_restore.take().unwrap_or(MINI_PLAIN_HEIGHT);
      (MINI_PLAIN_MIN, Size::new(size.width, height))
    }
  }

  /// Logical size and position to apply once the scale is known, if the scale is not 1.
  pub fn rescale_for_restore(&mut self, scale: f32) -> Option<(Point, Size)> {
    self.scale = Some(scale);
    let restored = !self.saved.is_maximized && !self.saved.is_full_screen;
    (restored && (scale - 1.0).abs() > 0.001)
      .then(|| self.saved.bounds.restored(scale, self.minimum()))
  }
}

/// Title bar and grip actions.
#[derive(Debug, Clone, Copy)]
pub enum Action {
  Drag,
  Resize(Direction),
  ToggleMaximize,
  Minimize,
  Close,
}

impl PartialEq for Action {
  fn eq(&self, other: &Self) -> bool {
    match (self, other) {
      (Self::Resize(a), Self::Resize(b)) => std::mem::discriminant(a) == std::mem::discriminant(b),
      _ => std::mem::discriminant(self) == std::mem::discriminant(other),
    }
  }
}

fn grip<'a>(
  direction: Direction,
  width: Length,
  height: Length,
  cursor: mouse::Interaction,
) -> Element<'a, Action> {
  mouse_area(space().width(width).height(height))
    .on_press(Action::Resize(direction))
    .interaction(cursor)
    .into()
}

/// The 8 resize grips, placed above the content.
#[must_use]
pub fn grips<'a>() -> Element<'a, Action> {
  use mouse::Interaction::{
    ResizingDiagonallyDown as DiagDown, ResizingDiagonallyUp as DiagUp,
    ResizingHorizontally as Horizontal, ResizingVertically as Vertical,
  };
  let fixed = Length::Fixed(GRIP);
  column![
    row![
      grip(Direction::NorthWest, fixed, fixed, DiagDown),
      grip(Direction::North, Fill, fixed, Vertical),
      grip(Direction::NorthEast, fixed, fixed, DiagUp),
    ],
    row![
      grip(Direction::West, fixed, Fill, Horizontal),
      space().width(Fill).height(Fill),
      grip(Direction::East, fixed, Fill, Horizontal),
    ]
    .height(Fill),
    row![
      grip(Direction::SouthWest, fixed, fixed, DiagUp),
      grip(Direction::South, Fill, fixed, Vertical),
      grip(Direction::SouthEast, fixed, fixed, DiagDown),
    ],
  ]
  .into()
}

fn bar_button<'a>(glyph: &'a str, action: Action, label: String) -> Element<'a, Action> {
  tip(
    icon_flat(glyph, Some(action), BAR_BUTTON_WIDTH, BAR_HEIGHT),
    label,
  )
}

/// Empty area that moves the window.
#[must_use]
pub fn drag_zone<'a>() -> Element<'a, Action> {
  mouse_area(container(space()).width(Fill).height(BAR_HEIGHT))
    .on_press(Action::Drag)
    .on_double_click(Action::ToggleMaximize)
    .into()
}

/// Minimize, maximize, close buttons.
#[must_use]
pub fn window_buttons<'a>(is_maximized: bool, i18n: &I18n) -> Element<'a, Action> {
  let maximize = if is_maximized {
    icons::RESTORE
  } else {
    icons::MAXIMIZE
  };
  row![
    bar_button(icons::MINIMIZE, Action::Minimize, i18n.t(tips::MINIMIZE)),
    bar_button(
      maximize,
      Action::ToggleMaximize,
      i18n.t(tips::maximize(is_maximized)),
    ),
    bar_button(icons::WIN_CLOSE, Action::Close, i18n.t(tips::CLOSE)),
  ]
  .height(BAR_HEIGHT)
  .into()
}

/// Full window: content, and grips only if the window is not maximized.
#[must_use]
pub fn frame<'a, Message: 'a>(
  content: Element<'a, Message>,
  is_maximized: bool,
  on_action: fn(Action) -> Message,
) -> Element<'a, Message> {
  if is_maximized {
    content
  } else {
    stack![content, grips().map(on_action)]
      .width(Fill)
      .height(Fill)
      .into()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn temp_path(name: &str) -> (crate::test_temp::TempDir, std::path::PathBuf) {
    let dir = crate::test_temp::TempDir::new("app-window");
    let path = dir.join(name);
    (dir, path)
  }

  #[test]
  fn a_window_born_hidden_defers_its_maximized_and_fullscreen_states() {
    let mut settings = PersistedWindowState {
      is_maximized: true,
      ..PersistedWindowState::default()
    }
    .settings();
    assert!(settings.visible && settings.maximized);
    let deferred = hide_at_creation(&mut settings);
    assert!(!settings.visible && !settings.maximized && !settings.fullscreen);
    assert_eq!(
      deferred,
      DeferredMode {
        maximized: true,
        fullscreen: false,
        mini_lyrics: false
      }
    );
  }

  #[test]
  fn bounds_round_trip_through_logical_pixels() {
    // Above the logical minimum at every scale.
    let bounds = WindowBounds {
      x: -1913,
      y: 37,
      width: 2437,
      height: 1663,
    };
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
      let (position, size) = bounds.to_logical(scale);
      assert_eq!(
        WindowBounds::from_logical(position, size, scale, min_size(None)),
        bounds,
        "scale {scale}"
      );
    }
  }

  #[test]
  fn logical_pixels_are_physical_pixels_divided_by_the_scale() {
    let (position, size) = WindowBounds {
      x: 300,
      y: 150,
      width: 1500,
      height: 900,
    }
    .to_logical(1.5);
    assert_eq!(position, Point::new(200.0, 100.0));
    assert_eq!(size, Size::new(1000.0, 600.0));
  }

  #[test]
  fn the_minimum_size_fits_the_screen_above_the_task_bar() {
    let on = |width, height| min_size(Some(Size::new(width, height)));
    assert_eq!(on(911.0, 512.0), Size::new(800.0, 464.0));
    assert_eq!(on(1366.0, 768.0), Size::new(800.0, 540.0));
    assert_eq!(on(1920.0, 1080.0), Size::new(800.0, 540.0));
    assert_eq!(on(640.0, 400.0), Size::new(640.0, 420.0));
    assert_eq!(min_size(None), Size::new(800.0, 540.0));
  }

  #[test]
  fn a_small_screen_gives_back_the_size_saved_on_it() {
    let saved = PersistedWindowState {
      bounds: WindowBounds {
        x: 0,
        y: 0,
        width: 1200,
        height: 696,
      },
      ..PersistedWindowState::default()
    };
    let mut tracker = WindowTracker::new(saved);
    tracker.rescale_for_restore(1.5);
    let small = Some(Size::new(911.0, 512.0));
    assert_eq!(
      tracker.screen_known(small),
      Some((Point::new(0.0, 0.0), Size::new(800.0, 464.0)))
    );
    assert_eq!(tracker.minimum(), Size::new(800.0, 464.0));
    let mut large = WindowTracker::new(saved);
    assert_eq!(large.screen_known(Some(Size::new(1920.0, 1080.0))), None);
  }

  #[test]
  fn from_logical_applies_the_minimum_size_like_riff() {
    let bounds = WindowBounds::from_logical(
      Point::new(0.0, 0.0),
      Size::new(100.0, 100.0),
      1.0,
      min_size(None),
    );
    assert_eq!((bounds.width, bounds.height), (MIN_WIDTH, MIN_HEIGHT));
  }

  #[test]
  fn the_minimum_size_is_a_logical_one_at_any_scale() {
    let bounds = WindowBounds::from_logical(
      Point::new(0.0, 0.0),
      Size::new(640.0, 400.0),
      2.0,
      min_size(None),
    );
    assert_eq!((bounds.width, bounds.height), (1600, 1080));
  }

  #[test]
  fn a_saved_size_under_the_minimum_is_never_given_back_to_the_window() {
    let minimum = Size::new(MIN_WIDTH as f32, MIN_HEIGHT as f32);
    let saved = PersistedWindowState {
      bounds: WindowBounds {
        x: 0,
        y: 0,
        width: 640,
        height: 400,
      },
      ..Default::default()
    };
    assert_eq!(saved.settings().size, minimum);
    let mut tracker = WindowTracker::new(saved);
    let (_, size) = tracker.rescale_for_restore(2.0).expect("restore");
    assert_eq!(size, minimum);
    tracker.enter_mini();
    let (_, size, _) = tracker.leave_mini().expect("mode compact");
    assert_eq!(size, minimum);
  }

  #[test]
  fn a_first_launch_keeps_the_fitted_size_as_the_saved_one() {
    let mut tracker = WindowTracker::new(PersistedWindowState::default());
    tracker.rescale_for_restore(2.0);
    tracker.first_launch_bounds(Some(Size::new(1280.0, 720.0)));
    assert_eq!(
      tracker.saved.bounds,
      WindowBounds {
        x: 128,
        y: 72,
        width: 2304,
        height: 1296
      }
    );
  }

  /// Placement the question is asked for, `ms` after `start`.
  fn query(tracker: &mut WindowTracker, start: Instant, ms: u64, height: f32) -> MaximizedQuery {
    tracker.resized(Size::new(1000.0, height));
    tracker.maximized_query(start + Duration::from_millis(ms))
  }

  #[test]
  fn the_resizes_caused_by_the_question_start_nothing() {
    let start = Instant::now();
    let mut tracker = tracker();
    tracker.moved(Point::new(50.0, 60.0));
    assert_eq!(query(&mut tracker, start, 0, 700.0), MaximizedQuery::Ask);
    assert_eq!(query(&mut tracker, start, 1, 700.0), MaximizedQuery::Skip);
    // macOS: the question changes the window style, which resizes it, then puts it back.
    assert_eq!(
      query(&mut tracker, start, 10, 672.0),
      MaximizedQuery::CheckAfter(Duration::from_millis(290))
    );
    // The answer lands on the passing size.
    tracker.maximized_state(false);
    assert_eq!(query(&mut tracker, start, 11, 700.0), MaximizedQuery::Skip);
    assert!(!tracker.maximized_check(start + MAXIMIZED_QUERY_DELAY));
    assert_eq!(tracker.saved.bounds.height, 700);
    assert_eq!(query(&mut tracker, start, 400, 700.0), MaximizedQuery::Skip);
  }

  #[test]
  fn changes_during_the_delay_are_asked_about_once_at_its_end() {
    let start = Instant::now();
    let mut tracker = tracker();
    tracker.moved(Point::new(50.0, 60.0));
    assert_eq!(query(&mut tracker, start, 0, 700.0), MaximizedQuery::Ask);
    assert_eq!(
      query(&mut tracker, start, 100, 750.0),
      MaximizedQuery::CheckAfter(Duration::from_millis(200))
    );
    assert_eq!(query(&mut tracker, start, 200, 800.0), MaximizedQuery::Skip);
    // Late timer: still a single check.
    assert_eq!(query(&mut tracker, start, 310, 820.0), MaximizedQuery::Skip);
    assert!(tracker.maximized_check(start + Duration::from_millis(320)));
    tracker.maximized_state(false);
    assert_eq!(tracker.saved.bounds.height, 820);
    // The check is a question too: it opens its own delay.
    assert_eq!(
      query(&mut tracker, start, 330, 792.0),
      MaximizedQuery::CheckAfter(Duration::from_millis(290))
    );
    assert!(tracker.maximized_check(start + Duration::from_millis(620)));
  }

  #[test]
  fn a_change_after_the_delay_is_asked_about_at_once() {
    let start = Instant::now();
    let mut tracker = tracker();
    assert_eq!(query(&mut tracker, start, 0, 700.0), MaximizedQuery::Ask);
    assert_eq!(query(&mut tracker, start, 300, 750.0), MaximizedQuery::Ask);
    tracker.moved(Point::new(0.0, 0.0));
    assert_eq!(
      tracker.maximized_query(start + Duration::from_millis(600)),
      MaximizedQuery::Ask
    );
  }

  #[test]
  fn a_known_scale_is_asked_about_even_if_nothing_else_changed() {
    let start = Instant::now();
    let mut tracker = WindowTracker::new(PersistedWindowState::default());
    tracker.moved(Point::new(50.0, 60.0));
    assert_eq!(query(&mut tracker, start, 0, 700.0), MaximizedQuery::Ask);
    tracker.maximized_state(false);
    tracker.rescale_for_restore(1.0);
    assert_eq!(
      tracker.maximized_query(start + MAXIMIZED_QUERY_DELAY),
      MaximizedQuery::Ask
    );
  }

  #[test]
  fn reads_the_file_written_by_riff() {
    let (_dir, path) = temp_path("tauri.json");
    let raw = "{\n  \"bounds\": {\n    \"x\": 12,\n    \"y\": -4,\n    \"width\": 1400,\n    \"height\": 900\n  },\n  \"isMaximized\": true,\n  \"isFullScreen\": false\n}";
    std::fs::write(&path, raw).unwrap();
    let state = PersistedWindowState::read(&path).expect("state");
    assert_eq!(
      state.bounds,
      WindowBounds {
        x: 12,
        y: -4,
        width: 1400,
        height: 900
      }
    );
    assert!(state.is_maximized);
    assert!(!state.is_full_screen);
  }

  #[test]
  fn writes_the_field_names_of_riff_and_reads_them_back() {
    let (_dir, path) = temp_path("native.json");
    let state = PersistedWindowState {
      bounds: WindowBounds {
        x: 1,
        y: 2,
        width: 900,
        height: 600,
      },
      is_maximized: true,
      is_full_screen: false,
    };
    state.write(&path).unwrap();
    let raw: serde_json::Value =
      serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["isMaximized"], serde_json::json!(true));
    assert_eq!(raw["bounds"]["width"], serde_json::json!(900));
    assert_eq!(PersistedWindowState::read(&path), Some(state));
    assert_eq!(crate::test_temp::leftover_tmp(path.parent().unwrap()), 0);
  }

  #[test]
  fn corrupt_or_missing_file_gives_none() {
    let (_dir, path) = temp_path("corrupt.json");
    std::fs::write(&path, "{ pas du json").unwrap();
    assert_eq!(PersistedWindowState::read(&path), None);
    assert_eq!(
      PersistedWindowState::read(&temp_path("absent.json").1),
      None
    );
  }

  fn tracker() -> WindowTracker {
    let mut tracker = WindowTracker::new(PersistedWindowState::default());
    tracker.rescale_for_restore(1.0);
    tracker
  }

  #[test]
  fn tracker_keeps_the_bounds_of_a_normal_window() {
    let mut tracker = tracker();
    tracker.moved(Point::new(50.0, 60.0));
    tracker.resized(Size::new(1000.0, 700.0));
    tracker.maximized_state(false);
    assert_eq!(
      tracker.closing_state(false, false).bounds,
      WindowBounds {
        x: 50,
        y: 60,
        width: 1000,
        height: 700
      }
    );
  }

  #[test]
  fn tracker_keeps_the_previous_bounds_when_maximized() {
    let mut tracker = tracker();
    tracker.moved(Point::new(50.0, 60.0));
    tracker.resized(Size::new(1000.0, 700.0));
    tracker.maximized_state(false);
    tracker.moved(Point::new(0.0, 0.0));
    tracker.resized(Size::new(2560.0, 1400.0));
    tracker.maximized_state(true);
    let state = tracker.closing_state(true, false);
    assert!(state.is_maximized);
    assert_eq!(
      state.bounds,
      WindowBounds {
        x: 50,
        y: 60,
        width: 1000,
        height: 700
      }
    );
  }

  #[test]
  fn tracker_ignores_a_minimized_window() {
    let mut tracker = tracker();
    tracker.moved(Point::new(50.0, 60.0));
    tracker.resized(Size::new(1000.0, 700.0));
    tracker.maximized_state(false);
    tracker.moved(Point::new(-32000.0, -32000.0));
    tracker.resized(Size::new(0.0, 0.0));
    tracker.maximized_state(false);
    assert_eq!(
      tracker.closing_state(false, false).bounds,
      WindowBounds {
        x: 50,
        y: 60,
        width: 1000,
        height: 700
      }
    );
  }

  #[test]
  fn tracker_uses_the_scale_for_the_saved_bounds() {
    let mut tracker = WindowTracker::new(PersistedWindowState::default());
    tracker.rescale_for_restore(1.5);
    tracker.moved(Point::new(100.0, 100.0));
    tracker.resized(Size::new(1000.0, 600.0));
    tracker.maximized_state(false);
    assert_eq!(
      tracker.closing_state(false, false).bounds,
      WindowBounds {
        x: 150,
        y: 150,
        width: 1500,
        height: 900
      }
    );
  }

  #[test]
  fn restore_is_only_needed_when_the_scale_is_not_one() {
    let saved = PersistedWindowState {
      bounds: WindowBounds {
        x: 300,
        y: 150,
        width: 1500,
        height: 900,
      },
      ..Default::default()
    };
    assert_eq!(WindowTracker::new(saved).rescale_for_restore(1.0), None);
    assert_eq!(
      WindowTracker::new(saved).rescale_for_restore(1.5),
      Some((Point::new(200.0, 100.0), Size::new(1000.0, 600.0)))
    );
  }

  #[test]
  fn a_lost_window_comes_back_centered_and_fitting() {
    let bounds = |x, y, width, height| WindowBounds {
      x,
      y,
      width,
      height,
    };
    let area = bounds(0, 0, 1920, 1032);
    assert_eq!(
      bounds(4000, 200, 1280, 800).moved_into(area),
      bounds(320, 116, 1280, 800)
    );
    assert_eq!(bounds(-3000, 0, 2560, 1400).moved_into(area), area);
    let left_of_main = bounds(-1920, 40, 1920, 1000);
    assert_eq!(
      bounds(9000, 9000, 920, 500).moved_into(left_of_main),
      bounds(-1420, 290, 920, 500)
    );
  }

  #[test]
  fn the_hold_on_a_window_is_its_title_bar_without_the_edges() {
    let bounds = |x, width| WindowBounds {
      x,
      y: 50,
      width,
      height: 800,
    };
    assert_eq!(bounds(100, 1280).title_bar(), [180, 56, 1300, 86]);
    // The mini lyrics window is narrow.
    assert_eq!(bounds(-40, 240).title_bar(), [20, 56, 140, 86]);
    let [left, _, right, _] = bounds(i32::MAX, u32::MAX).title_bar();
    assert!(left <= right);
  }

  #[test]
  fn restore_does_not_move_a_maximized_window() {
    let saved = PersistedWindowState {
      is_maximized: true,
      ..Default::default()
    };
    assert_eq!(WindowTracker::new(saved).rescale_for_restore(2.0), None);
  }

  fn in_normal_window(tracker: &mut WindowTracker) {
    tracker.moved(Point::new(50.0, 60.0));
    tracker.resized(Size::new(1000.0, 700.0));
    tracker.maximized_state(false);
  }

  #[test]
  fn entering_the_compact_mode_remembers_the_normal_bounds_and_restores_them() {
    let mut tracker = tracker();
    in_normal_window(&mut tracker);
    assert!(tracker.enter_mini());
    assert!(!tracker.enter_mini(), "already in compact mode");
    tracker.moved(Point::new(1500.0, 900.0));
    tracker.resized(MINI_SIZE);
    tracker.maximized_state(false);
    let (position, size, maximized) = tracker.leave_mini().expect("mode compact");
    assert_eq!(
      (position, size, maximized),
      (Point::new(50.0, 60.0), Size::new(1000.0, 700.0), false)
    );
    assert!(tracker.leave_mini().is_none());
  }

  #[test]
  fn a_window_closed_in_the_notification_area_hands_its_state_to_the_next_one() {
    let launch = PersistedWindowState::default();
    let mut tracker = WindowTracker::new(launch);
    tracker.first_launch = true;
    tracker.scale = Some(1.5);
    tracker.moved(Point::new(200.0, 120.0));
    tracker.resized(Size::new(1000.0, 700.0));
    tracker.maximized_state(false);
    let bounds = WindowBounds {
      x: 300,
      y: 180,
      width: 1500,
      height: 1050,
    };
    let mut enlarged = tracker.clone();
    enlarged.maximized_state(true);
    enlarged.resized(Size::new(1700.0, 960.0));
    tracker.leave(DeferredMode::default());
    assert_eq!(
      (tracker.saved.bounds, tracker.saved.is_maximized),
      (bounds, false)
    );
    // The scale and the screen are asked again: the bounds given back are the last ones, not those of the launch.
    let (position, size) = tracker.rescale_for_restore(1.5).expect("a scale of 1.5");
    assert_eq!(
      (position, size),
      (Point::new(200.0, 120.0), Size::new(1000.0, 700.0))
    );
    assert!(tracker.reopened && !tracker.first_launch);
    enlarged.leave(DeferredMode::default());
    assert_eq!(
      (enlarged.saved.bounds, enlarged.saved.is_maximized),
      (bounds, true)
    );
    // Born hidden, it had not been enlarged yet.
    let mut hidden = WindowTracker::new(launch);
    hidden.maximized_state(false);
    hidden.leave(DeferredMode {
      maximized: true,
      ..DeferredMode::default()
    });
    assert!(hidden.saved.is_maximized && hidden.is_maximized);
  }

  #[test]
  fn the_compact_window_never_overwrites_the_saved_window_state() {
    let mut tracker = tracker();
    in_normal_window(&mut tracker);
    tracker.enter_mini();
    tracker.moved(Point::new(1500.0, 900.0));
    tracker.resized(MINI_SIZE);
    tracker.maximized_state(false);
    let state = tracker.closing_state(false, false);
    assert_eq!(
      state.bounds,
      WindowBounds {
        x: 50,
        y: 60,
        width: 1000,
        height: 700
      }
    );
    assert!(!state.is_maximized);
  }

  #[test]
  fn a_maximized_window_comes_back_maximized_with_its_last_normal_bounds() {
    let mut tracker = tracker();
    in_normal_window(&mut tracker);
    tracker.moved(Point::new(0.0, 0.0));
    tracker.resized(Size::new(2560.0, 1400.0));
    tracker.maximized_state(true);
    tracker.enter_mini();
    let (position, size, maximized) = tracker.leave_mini().expect("mode compact");
    assert_eq!(
      (position, size, maximized),
      (Point::new(50.0, 60.0), Size::new(1000.0, 700.0), true)
    );
    assert!(tracker.closing_state(true, false).is_maximized);
  }
}
