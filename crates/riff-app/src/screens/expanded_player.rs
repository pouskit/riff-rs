//! Expanded player: a pane that rises from the bottom over the whole window, sidebar included, when the
//! playback bar is clicked. Only the title bar stays on top of it ([`window_frame::title_overlay`]). The cover on the left
//! with the title under it ([`super::playbar::expanded_meta`]), on the right four views, those of the right column
//! ([`super::right_panel`]) and "Sound", as tall as the cover, and at the bottom the controls of the bar
//! ([`super::playbar::expanded_bar`]). Its tab is its own: the column under it does not change.
//!
//! Motion: one [`Track`] (250 ms, ease-out) read by `App::now`, drawn by [`view_transition`] as a translation of the
//! pane inside the window clip. No message per frame: the ticker runs only while the track runs
//! (`App::layers_need_frames`), and "Reduce motion" makes the change instant ([`Gate::BOTH`]).
//!
//! Background: the colors of the cover, blurred by the worker of the immersive mode (320 x 180, asked only while the pane
//! is shown), under a veil of the page color that keeps the text readable. No shader nor pipeline is created for it:
//! outside the immersive mode it is drawn as a plain image.
//!
//! Cover memory: the large cover ([`crate::images::FULL_SIZES`], up to 5.8 MB of RGBA) is requested only while the pane is
//! shown (`App::wanted_images`), at the size it is drawn, and freed by [`App::expanded_settled`] once it is hidden, or
//! when that of the next track takes its place. The handle of the bar stands in until the large one has been decoded.

use super::backdrop;
use super::home::Roles;
use super::playbar;
use super::right_panel;
use super::window_frame;
use crate::app::{App, DEFAULT_WINDOW, Effect, Message};
use crate::images::{ImageKey, SIZE_CARD};
use crate::motion::{Gate, Timing, Track, ViewPose};
use crate::theme::icons;
use crate::theme::tokens;
use crate::theme::tokens::right_panel as rp;
use crate::ui::{ListId, SidePanel, UiMessage};
use crate::ui_ids::named;
use crate::widgets::view_transition::view_transition;
use crate::widgets::wheel::turned_wheel;
use iced::alignment::Vertical;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::{
  Row, column, container, image, mouse_area, opaque, row, scrollable, space, stack,
};
use iced::{Color, ContentFit, Element, Fill, Padding, Shadow, Size, Vector, border};
use std::time::Instant;

/// Rise and fall of the pane: `250ms ease-out`.
const SLIDE: Timing = Timing {
  duration_ms: 250.0,
  curve: [0.0, 0.0, 0.58, 1.0],
  gate: Gate::BOTH,
};

/// Margin around the cover and the views.
const GAP: f32 = tokens::css(32.0);
/// Height of the row that holds the collapse chevron.
const TOP_ROW: f32 = tokens::css(48.0);
/// Smallest and largest side of the cover.
const COVER_MIN: f32 = tokens::css(120.0);
const COVER_MAX: f32 = tokens::css(720.0);
/// Widest views: beyond it the rows would stretch for nothing.
const VIEW_MAX_WIDTH: f32 = tokens::css(560.0);
/// Under this cover side the views go down to the end of the title: a small window has no height to give away.
const SHORT_SIDE: f32 = tokens::css(320.0);
/// Between the title and what is around it.
const META_GAP: f32 = tokens::css(14.0);
/// Share of the page color over the blurred cover.
const VEIL: f32 = 0.72;

/// State of the pane.
#[derive(Debug, Clone, Copy)]
pub struct ExpandedPlayer {
  pub open: bool,
  /// Its tab, kept from one opening to the next. Never `Closed`.
  pub view: SidePanel,
  /// Share of the rise: 0 hidden, 1 fully risen.
  slide: Track,
  /// A transition was started at least once (not the case in tests and in the bench: the pane is then at rest).
  animated: bool,
  /// The large cover must be freed once the pane has gone.
  release: bool,
}

impl Default for ExpandedPlayer {
  fn default() -> Self {
    Self {
      open: false,
      view: SidePanel::Next,
      slide: Track::default(),
      animated: false,
      release: false,
    }
  }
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

  /// The pane is open, and drawn: the view in front is its own.
  #[must_use]
  pub fn expanded_open(&self) -> bool {
    self.ui.expanded.open && self.expanded_available()
  }

  /// Size of the large cover for the pixels it covers on this screen.
  #[must_use]
  pub fn expanded_cover_size(&self) -> u32 {
    let side = cover_side(self.window.size.unwrap_or(DEFAULT_WINDOW));
    let scale = self.window.scale.unwrap_or(1.0) * self.scale_factor();
    crate::images::full_size(side * scale)
  }

  /// Opens the pane on its last tab. No effect without a track or in compact mode.
  pub(crate) fn open_expanded(&mut self) -> Vec<Effect> {
    if self.ui.expanded.open || !self.expanded_available() {
      return Vec::new();
    }
    let mut effects = self.close_sound_window();
    // Its list is read from the top.
    self.ui.lists.remove(&ListId::Queue);
    self.ui.expanded.open = true;
    self.ui.expanded.release = false;
    if self.view_motion.enabled {
      self.now = Instant::now();
      self.ui.expanded.animated = true;
      self.ui.expanded.slide.set(1.0, self.now, SLIDE);
    }
    effects.extend(self.seen_view_changed());
    effects
  }

  /// Closes the pane; `None` if it was not open.
  pub(crate) fn close_expanded(&mut self) -> Option<Vec<Effect>> {
    if !self.ui.expanded.open {
      return None;
    }
    self.ui.lists.remove(&ListId::Queue);
    self.ui.expanded.open = false;
    self.ui.expanded.release = true;
    if self.view_motion.enabled {
      self.now = Instant::now();
      self.ui.expanded.slide.set(0.0, self.now, SLIDE);
    }
    self.expanded_settled(self.now);
    Some(self.seen_view_changed())
  }

  /// The current track is gone (queue emptied, playback stopped): the pane closes at once, without the fall, so that it
  /// does not come back by itself with the next track. Called after every message.
  pub(crate) fn close_expanded_without_track(&mut self) {
    if !self.ui.expanded.open || self.player.current.is_some() {
      return;
    }
    self.ui.expanded = ExpandedPlayer {
      release: true,
      view: self.ui.expanded.view,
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
    self.images.release_full(&keep);
  }
}

/// Side of the square cover: what is left of the window once the title bar, the collapse row, the title of the track, the
/// bottom and the margins are removed, without exceeding half of the width.
#[must_use]
pub fn cover_side(window: Size) -> f32 {
  let around = tokens::shell::TITLEBAR_HEIGHT
    + TOP_ROW
    + META_GAP
    + playbar::EXPANDED_META_HEIGHT
    + playbar::expanded_bar_height(window)
    + GAP;
  let width = (window.width - 3.0 * GAP) / 2.0;
  (window.height - around)
    .min(width)
    .clamp(COVER_MIN, COVER_MAX)
}

/// Size of the views beside a cover of `side`: what it leaves of the width, up to their maximum, and its height.
fn view_size(window: Size, side: f32) -> Size {
  let height = if side < SHORT_SIDE {
    side + META_GAP + playbar::EXPANDED_META_HEIGHT
  } else {
    side
  };
  Size::new(
    (window.width - side - 4.0 * GAP).clamp(COVER_MIN, VIEW_MAX_WIDTH),
    height,
  )
}

/// Width and height the lines of the lyrics have in the pane: the views without their tabs and the commands.
#[must_use]
pub fn lyrics_area(window: Size) -> (f32, f32) {
  let view = view_size(window, cover_side(window));
  (
    view.width - 2.0 * (rp::PADDING_SIDE + rp::LYRICS_PADDING_X),
    view.height - tokens::sidebar::TAB_HEIGHT - rp::BUTTON - 2.0 * rp::GAP,
  )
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
  let body = app.theme.theme.palette().background;
  let flat = |color: Color| {
    container(space())
      .width(Fill)
      .height(Fill)
      .style(move |_| container::Style::default().background(color))
  };
  let mut layers = stack![flat(body)].width(Fill).height(Fill);
  if let Some(colors) =
    backdrop::layer_image(&app.visuals.immersive_bg, ContentFit::Cover, 1.0 - VEIL)
  {
    layers = layers.push(colors);
  }
  layers.into()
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
        .full(&url, app.expanded_cover_size())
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

/// Views of the pane, in the order of their tabs.
const VIEWS: [(&str, SidePanel, &str); 4] = [
  ("expanded-tab-next", SidePanel::Next, "Next up"),
  ("expanded-tab-lyrics", SidePanel::Lyrics, "Lyrics"),
  ("expanded-tab-sound", SidePanel::Sound, "Sound"),
  ("expanded-tab-jam", SidePanel::Jam, "Jam"),
];

/// The four views behind their tabs, on the background of the pane.
fn views<'a>(app: &'a App, c: Roles, size: Size) -> Element<'a, Message> {
  let shown = if app.ui.expanded.open {
    app.seen_view()
  } else {
    app.ui.expanded.view
  };
  let tabs = VIEWS.into_iter().map(|(name, view, label)| {
    let message = Message::Ui(UiMessage::Side(view));
    named(
      name,
      super::queue_panel::tab(c, app.i18n.t(label), shown == view, message),
    )
  });
  // One row whatever the names, level with the cover: too long for a small window, the wheel moves it.
  let tabs = scrollable(container(Row::with_children(tabs)).padding([0.0, rp::TABS_INSET]))
    .direction(Direction::Horizontal(Scrollbar::hidden()));
  let tabs = turned_wheel(tabs);
  let lyrics = shown == SidePanel::Lyrics;
  let actions = (lyrics && app.lyrics.lyrics.is_some()).then(|| {
    container(right_panel::lyrics_actions(app))
      .padding([0.0, rp::PADDING_SIDE + rp::LYRICS_PADDING_X])
  });
  // Falling, the lyrics are already laid out for the column.
  let content = if lyrics && !app.ui.expanded.open {
    space().height(Fill).into()
  } else {
    right_panel::view_content(app, shown)
  };
  let body = column![tabs].push(actions).push(content).spacing(rp::GAP);
  named(
    "expanded-views",
    container(body)
      .width(size.width)
      .height(size.height)
      .clip(true),
  )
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
  let top = container(playbar::collapse_button(app))
    .padding(Padding::from([0.0, GAP]))
    .center_y(TOP_ROW)
    .width(Fill);
  // Side by side, their tops on the same line, the pair centered.
  let left = column![cover(app, c, side), playbar::expanded_meta(app, side)].spacing(META_GAP);
  let body = container(
    row![left, views(app, c, view_size(window, side))]
      .spacing(GAP * 1.5)
      .align_y(Vertical::Top),
  )
  .center(Fill)
  .padding([0.0, GAP]);
  let bottom =
    mouse_area(playbar::expanded_bar(app)).on_press(Message::Ui(UiMessage::CollapsePlayer));
  // The pane starts at the top of the window: its background hides the sidebar, its content starts under the title bar.
  let title = tokens::shell::TITLEBAR_HEIGHT;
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
  use crate::images::{ImageKey, SIZE_CARD};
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
    app.update(Message::NoOp);
    assert!(!app.ui.expanded.open);
    assert!(!app.ui.expanded.visible(app.now), "no fall");
    assert!(!app.ui.expanded.running(app.now));
    assert!(!app.animation_needed());
    app.player.current = Some(track());
    app.update(Message::NoOp);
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
    let large = ImageKey::new(&url, app.expanded_cover_size());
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
    // The large cover of the next track frees it.
    let mut next = track();
    next.id = Some("next".into());
    next.thumbnail = Some("https://img/next.jpg".into());
    app.player.current = Some(next);
    let other = ImageKey::new("https://img/next.jpg", large.size);
    assert!(app.wanted_images().contains(&other));
    let one = crate::images::Decoded {
      width: 1,
      height: 1,
      rgba: vec![0; 4],
    };
    app.update(Message::ImageLoaded(other.clone(), Ok(one.into())));
    assert!(app.images.get(&other).is_some());
    assert!(app.images.get(&large).is_none(), "one at a time");
    app.player.current = Some(track());
    let large = other;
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
    let empty = click_pane(&app, Point::new(400.0, 1040.0));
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
