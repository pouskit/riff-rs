//! Expanded player: a pane that rises from the bottom over the whole window, sidebar included, when the
//! playback bar is clicked. Only the title bar stays on top of it ([`window_frame::title_overlay`]). Cover on the left,
//! queue on the right (the list of the floating queue panel, see [`super::queue_panel`]), and at the bottom the title and the same controls as the bar ([`super::playbar::expanded_bar`]).
//!
//! Motion: one [`Track`] (250 ms, ease-out) read by `App::now`, drawn by [`view_transition`] as a translation of the
//! pane inside the window clip. No message per frame: the ticker runs only while the track runs
//! (`App::layers_need_frames`), and "Reduce motion" makes the change instant ([`Gate::BOTH`]).
//!
//! Background: the page color, plus the already decoded blurred cover when "cover background" is on. No second mesh
//! shader, pipeline or canvas is created for the pane. In immersive mode the pane draws the window backdrop (the same
//! canvas, through the same pipeline) under the page veil, and its queue card is translucent.
//!
//! Cover memory: the large cover (`SIZE_HERO`, 560 px, about 1.2 MB of RGBA) is requested only while the pane is shown
//! (`App::wanted_images`) and freed by [`App::expanded_settled`] once it is hidden. The 320 px handle of the bar
//! stands in until the large one has been decoded.

use super::audio_window;
use super::backdrop;
use super::home::Roles;
use super::playbar;
use super::queue_panel;
use super::window_frame;
use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::images::{ImageKey, SIZE_CARD, SIZE_HERO};
use crate::motion::{Gate, Timing, Track, ViewPose};
use crate::theme::icons;
use crate::theme::tokens;
use crate::ui::UiMessage;
use crate::widgets::view_transition::view_transition;
use iced::alignment::Vertical;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::{column, container, image, mouse_area, opaque, row, scrollable, space, stack};
use iced::{
  Background, Color, ContentFit, Element, Fill, Padding, Shadow, Shrink, Size, Vector, border,
};
use std::time::Instant;

/// Rise and fall of the pane: `250ms ease-out`.
const SLIDE: Timing = Timing {
  duration_ms: 250.0,
  curve: [0.0, 0.0, 0.58, 1.0],
  gate: Gate::BOTH,
};

/// Margin around the cover and the queue.
const GAP: f32 = tokens::css(32.0);
/// Height of the row that holds the collapse chevron, the pills of the track and its pin.
const TOP_ROW: f32 = tokens::css(48.0);
/// Smallest and largest side of the cover.
const COVER_MIN: f32 = tokens::css(120.0);
const COVER_MAX: f32 = tokens::css(720.0);
/// Widest queue column: beyond it the rows would stretch for nothing.
const QUEUE_MAX_WIDTH: f32 = tokens::css(560.0);

/// State of the pane.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExpandedPlayer {
  pub open: bool,
  /// Share of the rise: 0 hidden, 1 fully risen.
  slide: Track,
  /// A transition was started at least once (not the case in tests and in the bench: the pane is then at rest).
  animated: bool,
  /// The large cover must be freed once the pane has gone.
  release: bool,
}

impl ExpandedPlayer {
  /// Drawn: open, or still falling.
  #[must_use]
  pub fn visible(&self, now: Instant) -> bool {
    self.open || (self.animated && self.slide.value(now) > 0.0)
  }

  /// A transition is running: frames are needed.
  #[must_use]
  pub fn running(&self, now: Instant) -> bool {
    self.animated && self.slide.running(now)
  }

  /// Share of the pane still below the window; `None` at rest, fully risen.
  fn hidden(&self, now: Instant) -> Option<f32> {
    if !self.animated || (self.open && !self.running(now)) {
      return None;
    }
    Some(1.0 - self.slide.value(now).clamp(0.0, 1.0))
  }

  /// The top edge of the pane has reached the bottom of the title bar of height `title` in a window of height
  /// `window`: the title bar below it is hidden, the one drawn over the pane takes over.
  fn covers_title(&self, now: Instant, window: f32, title: f32) -> bool {
    self
      .hidden(now)
      .is_none_or(|hidden| hidden * window <= title)
  }
}

impl App {
  /// The pane can exist: a track is loaded and the window is not compact.
  fn expanded_available(&self) -> bool {
    self.player.current.is_some() && !self.compact_layout()
  }

  /// The pane is drawn (open, or finishing its fall).
  #[must_use]
  pub fn expanded_shown(&self) -> bool {
    self.expanded_available() && self.ui.expanded.visible(self.now)
  }

  /// Opens the pane. No effect without a track or in compact mode.
  pub(crate) fn open_expanded(&mut self) {
    if self.ui.expanded.open || !self.expanded_available() {
      return;
    }
    if self.ui.queue_panel.open {
      // The queue is part of the pane: the floating panel would show it twice.
      self.update(Message::Ui(UiMessage::ToggleQueuePanel));
    }
    self.ui.expanded.open = true;
    self.ui.expanded.release = false;
    if self.view_motion.enabled {
      self.now = Instant::now();
      self.ui.expanded.animated = true;
      self.ui.expanded.slide.set(1.0, self.now, SLIDE);
    }
  }

  /// Closes the pane; false if it was not open.
  pub(crate) fn close_expanded(&mut self) -> bool {
    if !self.ui.expanded.open {
      return false;
    }
    self.ui.expanded.open = false;
    self.ui.expanded.release = true;
    if self.view_motion.enabled {
      self.now = Instant::now();
      self.ui.expanded.slide.set(0.0, self.now, SLIDE);
    }
    self.expanded_settled(self.now);
    true
  }

  /// The current track is gone (queue emptied, playback stopped): the pane closes at once, without the fall, so that it
  /// does not come back by itself with the next track. Called after every message.
  pub(crate) fn close_expanded_without_track(&mut self) {
    if !self.ui.expanded.open || self.player.current.is_some() {
      return;
    }
    self.ui.expanded = ExpandedPlayer {
      release: true,
      ..ExpandedPlayer::default()
    };
    self.expanded_settled(self.now);
  }

  /// The pane has gone (end of the fall, or instant): the large cover is freed, except what another view still wants.
  pub fn expanded_settled(&mut self, now: Instant) {
    if !self.ui.expanded.release || self.ui.expanded.visible(now) {
      return;
    }
    self.ui.expanded.release = false;
    let keep = self.wanted_images();
    self.images.release_size(SIZE_HERO, &keep);
  }
}

/// Side of the square cover: what is left of the window once the title bar, the collapse row, the bottom and the
/// margins are removed, without exceeding half of the width.
#[must_use]
pub fn cover_side(window: Size) -> f32 {
  let bottom = playbar::expanded_bar_height(window);
  let height = window.height - tokens::shell::TITLEBAR_HEIGHT - TOP_ROW - bottom - 2.0 * GAP;
  let width = (window.width - 3.0 * GAP) / 2.0;
  height.min(width).clamp(COVER_MIN, COVER_MAX)
}

fn background(app: &App) -> Element<'_, Message> {
  if app.immersive_active() {
    let veil = Color {
      a: app.immersive_panel_alpha() * 0.35,
      ..Roles::of(app).page
    };
    let veil = container(space())
      .width(Fill)
      .height(Fill)
      .style(move |_| container::Style::default().background(veil));
    return stack![backdrop::immersive_layer(app), veil]
      .width(Fill)
      .height(Fill)
      .into();
  }
  let body = app.theme_fade.body.value(app.now);
  let flat = container(space())
    .width(Fill)
    .height(Fill)
    .style(move |_| container::Style::default().background(body));
  let visual = &app.settings.visual;
  if visual.cover_bg
    && !crate::motion::perf()
    && let Some(picture) = backdrop::layer_image(
      &app.visuals.cover_bg,
      ContentFit::Cover,
      visual.cover_bg_brightness as f32 / 100.0,
    )
  {
    return stack![flat, picture].width(Fill).height(Fill).into();
  }
  flat.into()
}

fn cover<'a>(app: &App, c: Roles, side: f32) -> Element<'a, Message> {
  let radius = tokens::radius::XL;
  let handle = app
    .player
    .current
    .as_ref()
    .and_then(|track| app.cover_of(track))
    .and_then(|url| {
      app
        .images
        .get(&ImageKey::new(&url, SIZE_HERO))
        .or_else(|| app.images.get(&ImageKey::new(&url, SIZE_CARD)))
        .cloned()
    });
  let picture: Element<'a, Message> = match handle {
    Some(handle) => image(handle)
      .width(side)
      .height(side)
      .content_fit(ContentFit::Cover)
      .border_radius(radius)
      .into(),
    None => container(icons::glyph_px(icons::MUSIC_NOTE, side * 0.3))
      .center(side)
      .style(move |_| {
        container::Style::default()
          .background(c.highest)
          .color(c.variant)
          .border(border::rounded(radius))
      })
      .into(),
  };
  container(picture)
    .style(move |_| container::Style {
      border: border::rounded(radius),
      shadow: Shadow {
        color: Color::from_rgba(0.0, 0.0, 0.0, 0.3),
        offset: Vector::new(0.0, tokens::css(8.0)),
        blur_radius: tokens::css(32.0),
      },
      ..container::Style::default()
    })
    .into()
}

fn queue<'a>(app: &App, c: Roles, width: f32) -> Element<'a, Message> {
  let immersive = app.immersive_active();
  let panel_alpha = app.immersive_panel_alpha();
  container(column![queue_panel::nav(app, c), queue_panel::list(app, c)])
    .width(width)
    .height(Fill)
    .clip(true)
    .style(move |_| {
      let style = container::Style::default();
      if immersive {
        style
          .background(Color {
            a: panel_alpha,
            ..c.high
          })
          .border(border::Border {
            color: Color {
              a: 0.08,
              ..c.on_surface
            },
            width: 1.0,
            radius: tokens::radius::XL.into(),
          })
      } else {
        style
          .background(Background::Color(c.high))
          .border(border::rounded(tokens::radius::XL))
      }
    })
    .into()
}

/// The pane, or `None` when it is hidden, without a track, or in compact mode.
#[must_use]
pub fn view(app: &App) -> Option<Element<'_, Message>> {
  if !app.expanded_shown() {
    return None;
  }
  let c = Roles::of(app);
  let window = app.window.size.unwrap_or(DEFAULT_WINDOW);
  let side = cover_side(window);
  // Too narrow for the pills: their row scrolls, the chevron and the pin stay.
  // The scrollbar gets its own space, under the pills.
  let thin = Scrollbar::new().width(2).scroller_width(2).spacing(2);
  let pills = scrollable(audio_window::track_pills(app))
    .direction(Direction::Horizontal(thin))
    .width(Shrink);
  // A jam shares the sound: nothing is kept there.
  let pin = app.jam.is_none().then(|| playbar::track_pin_button(app));
  let top = container(
    row![
      playbar::collapse_button(app),
      container(pills).center_x(Fill)
    ]
    .extend(pin)
    .spacing(GAP / 2.0)
    .align_y(Vertical::Center),
  )
  .padding(Padding::from([0.0, GAP]))
  .center_y(TOP_ROW)
  .width(Fill);
  // Cover and queue side by side, the pair centered: the queue takes what the cover leaves, up to its maximum.
  let queue_width = (window.width - side - 4.0 * GAP).clamp(COVER_MIN, QUEUE_MAX_WIDTH);
  let body = container(
    row![cover(app, c, side), queue(app, c, queue_width)]
      .spacing(GAP * 1.5)
      .align_y(Vertical::Center),
  )
  .center_x(Fill)
  .padding(Padding {
    right: GAP,
    bottom: GAP,
    left: GAP,
    ..Padding::ZERO
  })
  .height(Fill);
  let bottom =
    mouse_area(playbar::expanded_bar(app)).on_press(Message::Ui(UiMessage::CollapsePlayer));
  // The pane starts at the top of the window: its background hides the sidebar, its content starts under the title bar.
  let title = window_frame::titlebar_height(app);
  let pane = stack![
    background(app),
    column![space().height(title), top, body, bottom]
      .width(Fill)
      .height(Fill)
  ]
  .width(Fill)
  .height(Fill);
  let pose = app.ui.expanded.hidden(app.now).map(|hidden| ViewPose {
    opacity: 1.0,
    offset_y: hidden * window.height,
    scale: 1.0,
  });
  let layer = view_transition(opaque(pane), pose, None).interactive(app.ui.expanded.open);
  // Always a child of the stack (iced matches them by index): empty until the pane reaches the title bar.
  let bar: Element<'_, Message> = if app.ui.expanded.covers_title(app.now, window.height, title) {
    window_frame::title_overlay(app)
  } else {
    space().into()
  };
  Some(stack![layer, bar].width(Fill).height(Fill).into())
}

#[cfg(test)]
mod tests {
  use crate::app::{App, Message};
  use crate::i18n::I18n;
  use crate::images::{ImageKey, SIZE_CARD, SIZE_HERO};
  use crate::settings::NativeSettings;
  use crate::ui::UiMessage;
  use crate::user_data::Track;
  use crate::window::PersistedWindowState;
  use iced::{Point, Size};
  use std::time::Duration;

  fn track() -> Track {
    Track {
      id: Some("t1".to_string()),
      title: Some("Midnight City".to_string()),
      artist: Some("M83".to_string()),
      duration: Some(200.0),
      thumbnail: Some("https://example.org/cover.jpg".to_string()),
      ..Track::default()
    }
  }

  fn playing() -> App {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    app.window.size = Some(Size::new(1280.0, 800.0));
    app.visuals.warmup_frames = 0;
    app.player.current = Some(track());
    app
  }

  fn ui(app: &mut App, message: UiMessage) {
    app.update(Message::Ui(message));
  }

  #[test]
  fn expand_and_collapse_messages_open_and_close_the_pane() {
    let mut app = playing();
    ui(&mut app, UiMessage::ExpandPlayer);
    assert!(app.ui.expanded.open);
    ui(&mut app, UiMessage::CollapsePlayer);
    assert!(!app.ui.expanded.open);
  }

  #[test]
  fn nothing_opens_without_a_track() {
    let mut app = playing();
    app.player.current = None;
    ui(&mut app, UiMessage::ExpandPlayer);
    assert!(!app.ui.expanded.open);
  }

  #[test]
  fn the_pane_closes_at_once_when_the_track_goes_and_stays_closed_for_the_next_one() {
    let mut app = playing();
    app.view_motion.enabled = true;
    ui(&mut app, UiMessage::ExpandPlayer);
    app.player.current = None;
    ui(&mut app, UiMessage::QueueScrolled(0.0, 0.0));
    assert!(!app.ui.expanded.open);
    assert!(!app.ui.expanded.visible(app.now), "no fall");
    assert!(!app.ui.expanded.running(app.now));
    assert!(!app.animation_needed());
    app.player.current = Some(track());
    ui(&mut app, UiMessage::QueueScrolled(0.0, 0.0));
    assert!(!app.expanded_shown(), "the next track does not reopen it");
  }

  #[test]
  fn nothing_opens_in_compact_mode() {
    let mut app = playing();
    app.window.size = Some(crate::window::MINI_SIZE);
    assert!(app.compact_layout());
    ui(&mut app, UiMessage::ExpandPlayer);
    assert!(!app.ui.expanded.open);
  }

  #[test]
  fn escape_closes_the_pane_and_only_then_falls_through() {
    let mut app = playing();
    ui(&mut app, UiMessage::ExpandPlayer);
    app.update(Message::Escape);
    assert!(!app.ui.expanded.open);
  }

  #[test]
  fn escape_closes_the_karaoke_view_before_the_pane() {
    let mut app = playing();
    ui(&mut app, UiMessage::ExpandPlayer);
    app.lyrics.tvk_open = true;
    app.update(Message::Escape);
    assert!(!app.lyrics.tvk_open && app.ui.expanded.open);
    app.update(Message::Escape);
    assert!(!app.ui.expanded.open);
  }

  #[test]
  fn navigating_closes_the_pane() {
    let mut app = playing();
    ui(&mut app, UiMessage::ExpandPlayer);
    app.update(Message::Navigate(crate::screens::Screen::Albums));
    assert!(!app.ui.expanded.open);
  }

  #[test]
  fn opening_the_pane_closes_the_floating_queue_panel() {
    let mut app = playing();
    ui(&mut app, UiMessage::ToggleQueuePanel);
    assert!(app.ui.queue_panel.open);
    ui(&mut app, UiMessage::ExpandPlayer);
    assert!(app.ui.expanded.open && !app.ui.queue_panel.open);
  }

  #[test]
  fn the_title_bar_is_redrawn_over_the_pane_once_the_pane_reaches_it() {
    let mut app = playing();
    app.view_motion.enabled = true;
    let (height, title) = (1080.0, 40.0);
    ui(&mut app, UiMessage::ExpandPlayer);
    let t0 = app.now;
    let covers = |app: &App, at_ms: u64| {
      app
        .ui
        .expanded
        .covers_title(t0 + Duration::from_millis(at_ms), height, title)
    };
    assert!(!covers(&app, 0), "pane still below the window");
    assert!(!covers(&app, 100), "pane in the middle of the window");
    assert!(covers(&app, 250), "pane at rest covers the title bar");
    ui(&mut app, UiMessage::CollapsePlayer);
    let t1 = app.now;
    assert!(
      !app
        .ui
        .expanded
        .covers_title(t1 + Duration::from_millis(250), height, title),
      "pane fallen out of the window"
    );
  }

  #[test]
  fn the_pane_rises_and_falls_in_250_ms_then_the_frames_stop() {
    let mut app = playing();
    app.view_motion.enabled = true;
    assert!(!app.animation_needed());
    ui(&mut app, UiMessage::ExpandPlayer);
    let t0 = app.now;
    assert!(app.animation_needed(), "rising");
    assert!(super::view(&app).is_some());
    app.now = t0 + Duration::from_millis(249);
    assert!(app.animation_needed());
    app.now = t0 + Duration::from_millis(250);
    assert!(!app.animation_needed(), "at rest: no frame requested");
    ui(&mut app, UiMessage::CollapsePlayer);
    let t1 = app.now;
    assert!(app.animation_needed(), "falling");
    assert!(
      super::view(&app).is_some(),
      "drawn until the end of the fall"
    );
    app.now = t1 + Duration::from_millis(250);
    assert!(!app.animation_needed());
    assert!(super::view(&app).is_none());
  }

  #[test]
  fn the_large_cover_is_wanted_only_while_the_pane_is_shown_and_then_released() {
    let mut app = playing();
    let url = app.cover_of(&track()).expect("cover url");
    let small = ImageKey::new(&url, SIZE_CARD);
    let large = ImageKey::new(&url, SIZE_HERO);
    assert!(!app.wanted_images().contains(&large));
    ui(&mut app, UiMessage::ExpandPlayer);
    assert!(app.wanted_images().contains(&large));
    app.images.insert(
      large.clone(),
      crate::images::Decoded {
        width: 2,
        height: 2,
        rgba: vec![0; 16],
      },
    );
    assert!(app.images.get(&large).is_some());
    ui(&mut app, UiMessage::CollapsePlayer);
    app.expanded_settled(app.now);
    assert!(app.images.get(&large).is_none(), "freed on close");
    assert!(!app.wanted_images().contains(&large));
    assert!(app.wanted_images().contains(&small));
  }

  #[test]
  fn the_cover_stays_bounded_on_small_and_large_windows() {
    let small = super::cover_side(Size::new(800.0, 540.0));
    let large = super::cover_side(Size::new(2560.0, 1440.0));
    assert!((120.0..=300.0).contains(&small), "{small}");
    assert!(large > small && large <= 800.0, "{large}");
    // The cover plus the margins always fits in half of the width.
    assert!(small <= 800.0 / 2.0);
  }

  /// Bar-sized render: a click at `at` and the messages it produces.
  fn click_bar(app: &App, at: Point) -> Vec<Message> {
    let size = Size::new(1920.0, crate::screens::chrome::PLAYER_HEIGHT);
    let mut sim = iced_test::Simulator::with_size(
      iced::Settings::default(),
      size,
      crate::screens::playbar::player_bar(app),
    );
    sim.point_at(at);
    let _ = sim.simulate(iced_test::simulator::click());
    sim.into_messages().collect()
  }

  #[test]
  fn a_click_on_a_bar_button_keeps_its_action_and_does_not_expand() {
    let mut app = playing();
    app.window.size = Some(Size::new(1920.0, 1080.0));
    // Play button: center column, first row.
    let messages = click_bar(&app, Point::new(960.0, 30.0));
    assert!(!messages.is_empty());
    assert!(
      messages
        .iter()
        .all(|message| !matches!(message, Message::Ui(UiMessage::ExpandPlayer))),
      "{messages:?}"
    );
  }

  #[test]
  fn a_click_on_an_empty_part_of_the_bar_expands_the_player() {
    let mut app = playing();
    app.window.size = Some(Size::new(1920.0, 1080.0));
    let messages = click_bar(&app, Point::new(380.0, 46.0));
    assert!(
      messages
        .iter()
        .any(|message| matches!(message, Message::Ui(UiMessage::ExpandPlayer))),
      "{messages:?}"
    );
  }

  /// Messages produced by a click at `at` on the pane in a 1920x1080 window.
  fn click_pane(app: &App, at: Point) -> Vec<Message> {
    let mut sim = iced_test::Simulator::with_size(
      iced::Settings::default(),
      Size::new(1920.0, 1080.0),
      super::view(app).expect("pane"),
    );
    sim.point_at(at);
    let _ = sim.simulate(iced_test::simulator::click());
    sim.into_messages().collect()
  }

  #[test]
  fn a_click_on_the_bottom_bar_outside_its_buttons_collapses_the_pane() {
    let mut app = playing();
    app.window.size = Some(Size::new(1920.0, 1080.0));
    ui(&mut app, UiMessage::ExpandPlayer);
    let empty = click_pane(&app, Point::new(400.0, 960.0));
    assert!(
      empty
        .iter()
        .any(|message| matches!(message, Message::Ui(UiMessage::CollapsePlayer))),
      "{empty:?}"
    );
    // Play button: its own action, the pane stays.
    let play = click_pane(&app, Point::new(960.0, 1023.0));
    assert!(!play.is_empty());
    assert!(
      play
        .iter()
        .all(|message| !matches!(message, Message::Ui(UiMessage::CollapsePlayer))),
      "{play:?}"
    );
  }

  #[test]
  fn the_chevron_at_the_top_collapses_the_pane() {
    let mut app = playing();
    app.window.size = Some(Size::new(1920.0, 1080.0));
    ui(&mut app, UiMessage::ExpandPlayer);
    // Left of the pills of the track, which hold the middle of the row.
    let chevron = Point::new(super::GAP + 16.0, 60.0);
    let messages = click_pane(&app, chevron);
    assert!(
      messages
        .iter()
        .any(|message| matches!(message, Message::Ui(UiMessage::CollapsePlayer))),
      "{messages:?}"
    );
  }
}
