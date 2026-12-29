//! Barre de lecture `#playbar` de Riff 44.1.1.
//! The dimensions are in CSS pixels converted by [`tokens::css`];
//! voir [`tokens::playbar`].
//!
//! Three-column grid: cover, title and track buttons on the left; transport and wavy line
//! in the center; panels, audio and volume on the right. The cover is placed over the
//! bar: its ring (120 px) overflows the line, like `#m3c-canvas`.

use super::chrome::{queue_button_spec, tip_at, tips};
use super::common::artist_links;
use super::right_panel::{ellipsize, text_width};
use super::window_frame::overlay;
use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::audio_prefs::AudioMessage;
use crate::i18n::I18n;
use crate::images::{ImageKey, SIZE_CARD};
use crate::jam::JamMessage;
use crate::library::format_duration;
use crate::motion::{self, ControlKey, HoverMix};
use crate::prefs::{BoolKey, SettingsMessage};
use crate::theme::tokens::playbar as bar;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{PlayerMessage, SidePanel, TrackCommand, UiMessage};
use crate::ui_ids::named;
use crate::user_data::Track;
use crate::visuals::canvas::{CoverLayer, MiniBarsCanvas, ShapeCover, shape_radii};
use crate::visuals::playbar::{MorphIcon, scrub_extent};
use crate::visuals::{shapes, spinner, viz};
use crate::widgets::button::outlined;
use crate::widgets::focus::{Focus, focusable};
use crate::widgets::menu::MenuItem;
use crate::widgets::touch::Touch;
use iced::alignment::Vertical;
use iced::widget::canvas::{self, Frame, Geometry, LineCap, LineJoin, Path, Stroke};
use iced::widget::text::LineHeight;
use iced::widget::{
  Row, button, canvas as canvas_widget, column, container, image, mouse_area, pin, row, space,
  stack, text,
};
use iced::{
  Background, Border, Color, Element, Event, Fill, Gradient, Length, Padding, Point, Radians,
  Rectangle, Renderer, Shadow, Size, Theme, Vector, border, gradient, mouse,
};
use material_colors::color::Rgb;
use std::cell::Cell;

/// Tooltip above the button: the bar touches the bottom of the window.
fn tip<'a>(content: Element<'a, Message>, label: String) -> Element<'a, Message> {
  tip_at(content, label, iced::widget::tooltip::Position::Top)
}

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

fn player(message: PlayerMessage) -> Message {
  Message::Player(message)
}

/// Riff color roles used by the bar (`--md-sys-color-*`).
#[derive(Clone, Copy)]
struct Roles {
  on_surface: Color,
  variant: Color,
  outline: Color,
  container: Color,
  high: Color,
  highest: Color,
  primary: Color,
  on_primary: Color,
  /// `.btn-play-pause` background: `primary` that fades in 150 ms when the theme changes.
  play: Color,
  /// `--panel-bg`: bar background.
  panel: Color,
}

fn rgb(color: Rgb) -> Color {
  Color::from_rgb8(color.red, color.green, color.blue)
}

impl Roles {
  fn of(app: &App) -> Self {
    let s = &app.theme.scheme;
    Self {
      on_surface: rgb(s.on_surface),
      variant: rgb(s.on_surface_variant),
      outline: rgb(s.outline),
      container: rgb(s.surface_container),
      high: rgb(s.surface_container_high),
      highest: rgb(s.surface_container_highest),
      primary: rgb(s.primary),
      on_primary: rgb(s.on_primary),
      play: app.theme_fade.play.value(app.now),
      panel: rgb(s.surface_container_low),
    }
  }
}

/// `color` placed at `alpha` over `below`: the `opacity` of a whole element.
fn blend(color: Color, below: Color, alpha: f32) -> Color {
  Color::from_rgb(
    color.r * alpha + below.r * (1.0 - alpha),
    color.g * alpha + below.g * (1.0 - alpha),
    color.b * alpha + below.b * (1.0 - alpha),
  )
}

/// Radius of a round button depending on its state: circle, 40 % on hover, 12 px on press.
pub(super) fn state_radius(size: f32, status: button::Status) -> f32 {
  match status {
    button::Status::Hovered => size * bar::HOVER_RADIUS_SHARE,
    button::Status::Pressed => bar::PRESSED_RADIUS,
    button::Status::Active | button::Status::Disabled => size / 2.0,
  }
}

fn round_style(
  size: f32,
  status: button::Status,
  background: Color,
  label: Color,
) -> button::Style {
  button::Style {
    background: Some(Background::Color(background)),
    text_color: label,
    border: border::rounded(state_radius(size, status)),
    ..button::Style::default()
  }
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
  from + (to - from) * t
}

fn lerp_color(from: Color, to: Color, t: f32) -> Color {
  Color::from_rgb(
    lerp(from.r, to.r, t),
    lerp(from.g, to.g, t),
    lerp(from.b, to.b, t),
  )
}

/// Round button between rest and hover, at the transition progress: background and text in `.18s ease`, radius from 50 % to 40 %
/// in `.22s`. Pressing stays instant. The colors are `(background, text)`.
fn hover_style(
  size: f32,
  status: button::Status,
  mix: HoverMix,
  rest: (Color, Color),
  hovered: (Color, Color),
  pressed: (Color, Color),
) -> button::Style {
  if status == button::Status::Pressed {
    return round_style(size, status, pressed.0, pressed.1);
  }
  let (fill, label) = (
    lerp_color(rest.0, hovered.0, mix.color),
    lerp_color(rest.1, hovered.1, mix.color),
  );
  // `.pressed` holds at least 180 ms after release then goes to `PRESS` (150 ms); the 12 px radius
  // is that of `:active` alone, not of `.pressed`.
  button::Style {
    background: Some(Background::Color(lerp_color(fill, pressed.0, mix.press))),
    text_color: lerp_color(label, pressed.1, mix.press),
    border: border::rounded(lerp(size / 2.0, size * bar::HOVER_RADIUS_SHARE, mix.shape)),
    ..button::Style::default()
  }
}

/// `.btn-icon-pill` : fond `surface-container`, `surface-container-highest` au survol, calque `--hl`
/// of 12 % on press. `lit`: `#btn-toggle-queue-panel.active`.
/// On hover the background is `highest` alone (`background: highest` of `:hover` resets `background-image: none`, measured on
/// `08b-survol-bouton`); on exit the `--hl` layer goes back to 8 % and fades with the background.
fn pill_style(
  roles: Roles,
  lit: bool,
  mix: HoverMix,
) -> impl Fn(&Theme, button::Status) -> button::Style {
  move |theme, status| {
    let label = if lit { roles.primary } else { roles.variant };
    let hot = if lit { roles.primary } else { roles.on_surface };
    let mut style = hover_style(
      bar::PILL,
      status,
      mix,
      (roles.container, label),
      (roles.highest, hot),
      (overlay(roles.highest, roles.on_surface, 0.12), hot),
    );
    if !mix.hovered
      && mix.color > 0.0
      && status != button::Status::Pressed
      && let Some(Background::Color(fill)) = style.background
    {
      style.background = Some(Background::Color(overlay(
        fill,
        roles.on_surface,
        bar::HOVER_LAYER * mix.color,
      )));
    }
    outlined(theme, status, style)
  }
}

/// `#btn-shuffle`, `#btn-repeat`: `surface-container-high` at 85 % opacity, solid `primary` once
/// fois actifs.
fn toggle_style(
  roles: Roles,
  active: bool,
  mix: HoverMix,
) -> impl Fn(&Theme, button::Status) -> button::Style {
  move |theme, status| outlined(theme, status, toggle_fill(roles, active, mix, status))
}

fn toggle_fill(roles: Roles, active: bool, mix: HoverMix, status: button::Status) -> button::Style {
  if active {
    let tint = |share| {
      (
        overlay(roles.primary, roles.on_surface, share),
        roles.on_primary,
      )
    };
    return hover_style(bar::PILL, status, mix, tint(0.0), tint(0.08), tint(0.12));
  }
  let hot = |share| {
    (
      overlay(roles.highest, roles.on_surface, share),
      roles.on_surface,
    )
  };
  hover_style(
    bar::PILL,
    status,
    mix,
    (
      blend(roles.high, roles.panel, 0.85),
      blend(roles.variant, roles.panel, 0.85),
    ),
    hot(0.08),
    hot(0.12),
  )
}

/// `#btn-prev`, `#btn-next` : `surface-container-high`, texte `on-surface`.
fn skip_style(roles: Roles, mix: HoverMix) -> impl Fn(&Theme, button::Status) -> button::Style {
  move |theme, status| {
    let style = hover_style(
      bar::SKIP,
      status,
      mix,
      (roles.high, roles.on_surface),
      (
        overlay(roles.highest, roles.on_surface, 0.08),
        roles.on_surface,
      ),
      (
        overlay(roles.highest, roles.on_surface, 0.12),
        roles.on_surface,
      ),
    );
    outlined(theme, status, style)
  }
}

/// `.btn-play-pause`: `primary` (92 % on hover, mixed with white).
fn play_style(roles: Roles, radius: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
  move |theme, status| {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    let fill = if hovered {
      blend(roles.play, Color::WHITE, 0.92)
    } else {
      roles.play
    };
    let style = button::Style {
      background: Some(Background::Color(fill)),
      text_color: roles.on_primary,
      border: border::rounded(radius),
      ..button::Style::default()
    };
    outlined(theme, status, style)
  }
}

/// Animated hover key of a button: the two hearts of `#fav-icon` are a single button of which only the `fill` attribute changes.
fn hover_key(glyph: &'static str) -> ControlKey {
  ControlKey::from(if glyph == icons::FAVORITE_FILLED {
    icons::FAVORITE
  } else {
    glyph
  })
}

/// Bar button: centered glyph, keyboard focus, activation by message. `ripple`: `currentColor` of the click ripple.
fn control<'a>(
  glyph: &'static str,
  message: Message,
  width: f32,
  height: f32,
  focus_radius: f32,
  ripple: Color,
  style: impl Fn(&Theme, button::Status) -> button::Style + 'a,
) -> Focus<'a, Message, Renderer> {
  // The animated hover needs the enter and exit instants: they go through the application state.
  let key = hover_key(glyph);
  let mix = motion::view_mix(key);
  let size = width.min(height);
  let radius = lerp(size / 2.0, size * bar::HOVER_RADIUS_SHARE, mix.shape);
  control_with(
    container(icons::glyph(glyph, 16.0)).center(Fill).into(),
    message,
    width,
    height,
    focus_radius,
    Touch::new(key, move |_| ripple, radius).map(|touch| touch.hover(key)),
    style,
  )
}

/// Bar button whose content is given.
fn control_with<'a>(
  content: Element<'a, Message>,
  message: Message,
  width: f32,
  height: f32,
  focus_radius: f32,
  touch: Option<Touch<'a, Message>>,
  style: impl Fn(&Theme, button::Status) -> button::Style + 'a,
) -> Focus<'a, Message, Renderer> {
  let widget = button(content)
    .padding(0)
    .width(width)
    .height(height)
    .style(style)
    .on_press(message.clone());
  let mut focus = focusable(widget)
    .on_activate(Some(message))
    .radius(focus_radius);
  if let Some(touch) = touch {
    focus = focus.touch(touch);
  }
  focus
}

/// Buttons of the right column that leave a narrow bar; the queue, the lyrics, the mute button and the volume stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Controls {
  bars: bool,
  expand: bool,
  audio: bool,
  jam: bool,
  /// The mark of private listening: never leaves while it is on.
  private: bool,
}

impl Controls {
  /// A button is missing: the "..." menu has to offer it. The animated bars are no button.
  fn hides_button(self) -> bool {
    !self.expand || !self.audio || !self.jam
  }
}

/// Width of the right column.
fn right_width(shown: Controls, volume: f32) -> f32 {
  // The queue and lyrics buttons, then the optional ones; the mute button goes with the volume.
  let pills = [
    true,
    true,
    shown.expand,
    shown.audio,
    shown.jam,
    shown.private,
  ]
  .into_iter()
  .filter(|&shown| shown)
  .count();
  let bars = if shown.bars {
    bar::MINI_BARS_WIDTH + bar::RIGHT_GAP
  } else {
    0.0
  };
  bars
    + pills as f32 * (bar::PILL + bar::RIGHT_GAP)
    + bar::PILL
    + bar::VOLUME_GAP
    + volume
    + bar::RIGHT_PADDING
}

/// Controls of a right column `room` wide. They leave in this order: animated bars, expand, audio, Jam. `bars`: the
/// setting shows the bars; `expanded`: the column of the expanded player, without the expand button.
fn visible_controls(room: f32, expanded: bool, bars: bool, private: bool) -> Controls {
  let mut shown = Controls {
    bars,
    expand: !expanded,
    audio: true,
    jam: true,
    private,
  };
  let leaving: [fn(&mut Controls); 4] = [
    |shown| shown.bars = false,
    |shown| shown.expand = false,
    |shown| shown.audio = false,
    |shown| shown.jam = false,
  ];
  for leave in leaving {
    if right_width(shown, bar::VOLUME_WIDTH) <= room {
      break;
    }
    leave(&mut shown);
  }
  shown
}

/// Width of the left column with `buttons` buttons beside a title of [`bar::TITLE_ROOM`].
fn left_width(buttons: usize) -> f32 {
  bar::LEFT_PADDING
    + bar::COVER
    + bar::LEFT_GAP
    + bar::TITLE_ROOM
    + buttons as f32 * (bar::LEFT_GAP + bar::PILL)
}

/// Track buttons that fit beside the title in a left column `room` wide, in their order of [`current_commands`], and
/// whether the "..." button is needed: a button is missing here or, with `hidden`, in the right column.
fn visible_actions(
  room: f32,
  mut commands: Vec<TrackCommand>,
  hidden: bool,
) -> (Vec<TrackCommand>, bool) {
  if !hidden && room >= left_width(commands.len()) {
    return (commands, false);
  }
  // Most used first. The "..." button takes one place.
  let step = bar::LEFT_GAP + bar::PILL;
  let slots = ((room - left_width(1)) / step).floor().max(0.0) as usize;
  let kept: Vec<TrackCommand> = [
    TrackCommand::ToggleFavorite,
    TrackCommand::BlockTrack,
    TrackCommand::Download,
    TrackCommand::Share,
    TrackCommand::Rename,
  ]
  .into_iter()
  .filter(|command| commands.contains(command))
  .take(slots)
  .collect();
  commands.retain(|command| kept.contains(command));
  (commands, true)
}

/// Widths of the three columns of the bar, and what the side columns show.
#[derive(Debug)]
struct BarLayout {
  left: f32,
  center: f32,
  right: f32,
  volume: f32,
  controls: Controls,
  actions: Vec<TrackCommand>,
  more: bool,
}

impl BarLayout {
  /// Width left to the title and artist lines.
  fn text_room(&self) -> f32 {
    let buttons = self.actions.len() + usize::from(self.more);
    self.left - left_width(buttons) + bar::TITLE_ROOM - bar::META_PADDING_RIGHT
  }
}

/// Layout of the bar in a window `window` wide. `commands`: the buttons of the current track, if there is one.
fn bar_layout(
  window: f32,
  commands: Option<Vec<TrackCommand>>,
  bars: bool,
  private: bool,
) -> BarLayout {
  let total = (window - 2.0 * bar::PADDING_X - 2.0 * bar::COLUMN_GAP).max(0.0);
  let mut center = center_width(window);
  let side = (total - center) / 2.0;
  let mut volume = bar::VOLUME_WIDTH;
  let Some(commands) = commands else {
    // No title to keep and no "..." menu: the right column takes the room it needs.
    let controls = visible_controls(total - center, false, bars, private);
    let right = right_width(controls, volume).max(side);
    return BarLayout {
      left: total - center - right,
      center,
      right,
      volume,
      controls,
      actions: Vec::new(),
      more: false,
    };
  };
  let controls = visible_controls(side, false, bars, private);
  let (actions, more) = visible_actions(side, commands, controls.hides_button());
  let needed = left_width(usize::from(more));
  let mut left = side;
  if side < needed {
    // The title first: the volume slider shrinks, then the center, and the right column gives up what it can spare.
    let missing = needed + right_width(controls, volume) + center - total;
    let from_volume = missing.clamp(0.0, volume - bar::VOLUME_MIN);
    volume -= from_volume;
    center -= (missing - from_volume).clamp(0.0, (center - bar::CENTER_MIN).max(0.0));
    // Under the supported widths, the cover and the "..." button stay.
    left = needed
      .min(total - center - right_width(controls, volume))
      .max(left_width(usize::from(more)) - bar::TITLE_ROOM);
  }
  BarLayout {
    left,
    center,
    right: total - center - left,
    volume,
    controls,
    actions,
    more,
  }
}

fn window_width(app: &App) -> f32 {
  app.window.layout_size().unwrap_or(DEFAULT_WINDOW).width
}

/// The setting shows the animated bars in the right column.
fn mini_bars_on(app: &App) -> bool {
  app.settings.visual.bar_wave && !app.settings.visual.bar_viz_behind
}

fn layout_of(app: &App) -> BarLayout {
  bar_layout(
    window_width(app),
    app.player.current.as_ref().map(current_commands),
    mini_bars_on(app),
    app.settings.private_listening,
  )
}

/// Entries the "..." menu of the current track adds for the right column buttons the bar has no room for, with the
/// labels and the messages of these buttons.
#[must_use]
pub fn hidden_control_entries(app: &App) -> Vec<MenuItem<Message>> {
  if app.ui.expanded.open || app.compact_layout() {
    return Vec::new();
  }
  let shown = layout_of(app).controls;
  let mut entries: Vec<MenuItem<Message>> = [
    (
      shown.expand,
      app.i18n.t(tips::EXPAND_PLAYER),
      icons::PL_CHEVRON_UP,
      ui(UiMessage::ExpandPlayer),
    ),
    (
      shown.audio,
      app.i18n.t(tips::AUDIO),
      icons::TUNE,
      Message::AudioPrefs(crate::audio_prefs::AudioMessage::Open),
    ),
    (
      shown.jam,
      jam_label(app),
      icons::JAM,
      Message::Jam(JamMessage::TogglePanel),
    ),
  ]
  .into_iter()
  .filter(|(shown, ..)| !shown)
  .map(|(_, label, icon, message)| MenuItem::new(label, message).icon(icon))
  .collect();
  if let Some(first) = entries.first_mut() {
    first.divider_before = true;
  }
  entries
}

fn pill<'a>(
  app: &App,
  roles: Roles,
  glyph: &'static str,
  message: Message,
  lit: bool,
) -> Element<'a, Message> {
  control(
    glyph,
    message,
    bar::PILL,
    bar::PILL,
    bar::PILL / 2.0,
    if lit { roles.primary } else { roles.variant },
    pill_style(roles, lit, app.ui.controls.mix(hover_key(glyph), app.now)),
  )
  .into()
}

/// Tooltip of the mark of private listening.
pub(super) const PRIVATE_ON: &str = "Private listening is on";

pub(super) fn private_switch(on: bool) -> Message {
  Message::Settings(SettingsMessage::SetBool(BoolKey::PrivateListening, on))
}

/// The check of private listening in the "..." menu of the current track.
#[must_use]
pub fn private_entry(app: &App) -> MenuItem<Message> {
  let on = app.settings.private_listening;
  MenuItem::new(app.i18n.t("Private listening"), private_switch(!on))
    .icon(icons::PRIVATE)
    .active(on)
    .divider_before()
}

/// "..." button of the current track: it opens its menu at the pointer, like `list-more`.
fn more_button<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let menu = |position| ui(UiMessage::CurrentMenu(position));
  let dots = control(
    icons::MORE,
    menu(Point::ORIGIN),
    bar::PILL,
    bar::PILL,
    bar::PILL / 2.0,
    roles.variant,
    pill_style(roles, false, app.ui.controls.mix(icons::MORE, app.now)),
  )
  .on_left_press(menu)
  .on_context(menu);
  tip(named("bar-more", dots), app.i18n.t("More options"))
}

/// Shuffle or repeat: the 36 px button in the 40 px cell that carries
/// the `box-shadow: 0 0 0 2px primary-container, 0 2px 8px rgba(0, 0, 0, .25)` ring of the active state.
fn toggle<'a>(
  app: &App,
  roles: Roles,
  glyph: &'static str,
  active: bool,
  message: Message,
) -> Element<'a, Message> {
  let button = control(
    glyph,
    message,
    bar::PILL,
    bar::PILL,
    bar::PILL / 2.0,
    if active {
      roles.on_primary
    } else {
      roles.on_surface
    },
    toggle_style(roles, active, app.ui.controls.mix(glyph, app.now)),
  );
  let cell = bar::PILL + 2.0 * bar::RING;
  container(button)
    .center(cell)
    .style(move |_| {
      if !active {
        return container::Style::default();
      }
      container::Style {
        border: Border {
          color: Color {
            a: 0.18,
            ..roles.primary
          },
          width: bar::RING,
          radius: (cell / 2.0).into(),
        },
        shadow: Shadow {
          color: Color::from_rgba(0.0, 0.0, 0.0, 0.25),
          offset: Vector::new(0.0, tokens::css(2.0)),
          blur_radius: tokens::css(8.0),
        },
        ..container::Style::default()
      }
    })
    .into()
}

/// Buttons of the current track in Riff's order: favorite, dislike (block the track),
/// rename, download (non-local track), share.
pub fn current_commands(track: &Track) -> Vec<TrackCommand> {
  let mut commands = vec![
    TrackCommand::ToggleFavorite,
    TrackCommand::BlockTrack,
    TrackCommand::Rename,
  ];
  if !track.is_local() {
    commands.push(TrackCommand::Download);
  }
  commands.push(TrackCommand::Share);
  commands
}

/// Shape profiles: computed only once.
pub(super) static PROFILES: std::sync::LazyLock<Vec<Vec<f32>>> =
  std::sync::LazyLock::new(shapes::all_profiles);

/// Track cover (bar-sized, already placed) and the ring to place above the bar: 72 px square with corners
/// of 12 px, or shape (`#m3c-canvas`, 120 px centered on the 72 px cover). The image and its mask are
/// cut at the edges of the bar; the progress ring is a second canvas the size of the bar, which overflows on hover
/// (`.playbar`: `overflow: visible`). The canvases have the size of the bar: a `pin` at the center of the canvas of
/// 120 px would have a negative ordinate and its clipped bounds would shift it upward (measured: 6.6 px).
fn current_cover<'a>(
  app: &App,
  track: &Track,
  roles: Roles,
  center: Point,
) -> (Element<'a, Message>, Option<Element<'a, Message>>) {
  let url = app.cover_of(track);
  let picture = url
    .as_deref()
    .and_then(|url| app.images.get(&ImageKey::new(url, SIZE_CARD)).cloned());
  if !app.m3_cover_on() || app.lyrics.tvk_open {
    // `.track-artwork` : `border-radius: var(--md-shape-corner-medium)`.
    let square: Element<'a, Message> = match picture {
      Some(handle) => image(handle)
        .width(bar::COVER)
        .height(bar::COVER)
        .content_fit(iced::ContentFit::Cover)
        .border_radius(tokens::radius::M)
        .into(),
      // `.artwork-fallback` : `surface-container-highest`.
      None => container(space())
        .width(bar::COVER)
        .height(bar::COVER)
        .style(move |_| {
          container::Style::default()
            .background(roles.highest)
            .border(border::rounded(tokens::radius::M))
        })
        .into(),
    };
    let square = pin(square)
      .x(center.x - bar::COVER / 2.0)
      .y(center.y - bar::COVER / 2.0);
    return (square.into(), None);
  }
  let duration = app
    .playback
    .duration
    .map_or(0.0, |duration| duration.as_secs_f32());
  let progress = if duration > 0.0 {
    (app.playback.position.as_secs_f32() / duration).clamp(0.0, 1.0)
  } else {
    0.0
  };
  let hover = app.visuals.shape.hover_progress;
  let immersive = app.immersive_active();
  let program = |layer, center| ShapeCover {
    radii: shape_radii(&app.visuals.shape, &PROFILES),
    rotation: app.visuals.shape.rotation,
    phase: app.visuals.shape.phase,
    progress,
    has_image: picture.is_some(),
    ring: roles.primary,
    background: roles.panel,
    fill: roles.highest,
    cover: bar::SHAPE_COVER,
    hover,
    unit: 1.0,
    center,
    layer,
    mask_exterior: !immersive,
  };
  let shape = canvas_widget(program(CoverLayer::Body, Some(center)))
    .width(Fill)
    .height(bar::HEIGHT);
  // A `Frame` clips its drawing at its edges (like Riff's `<canvas>`): the ring canvas rises above the bar, up to the
  // top of Riff's 120 px canvas (centered on the cover), so that the lifted and enlarged ring overflows the top edge of the bar.
  let above = (bar::COVER_CANVAS / 2.0 - center.y).max(0.0);
  let ring = pin(
    canvas_widget(program(
      CoverLayer::Ring,
      Some(Point::new(center.x, center.y + above)),
    ))
    .width(Fill)
    .height(bar::HEIGHT + above),
  )
  .y(-above);
  // `#playbar-artwork-wrapper`: 72 px, fixed during hover (the hover does not depend on the growing cover).
  let hitbox = container(
    mouse_area(space().width(bar::COVER).height(bar::COVER))
      .on_enter(ui(UiMessage::CoverHover(true)))
      .on_exit(ui(UiMessage::CoverHover(false))),
  )
  .padding(Padding {
    left: center.x - bar::COVER / 2.0,
    top: center.y - bar::COVER / 2.0,
    ..Padding::ZERO
  })
  .width(Fill)
  .height(bar::HEIGHT);
  let element = match picture {
    Some(handle) => {
      // `imgSize = Math.ceil(currentCover * 1.06)`, in CSS pixels, centered on the lifted cover.
      let scale = if immersive {
        1.0
      } else {
        tokens::halo::IMAGE_SCALE
      };
      let side = tokens::css((70.0_f32 * (1.0 + tokens::halo::HOVER_SCALE * hover) * scale).ceil());
      let lift = tokens::css(tokens::halo::HOVER_LIFT) * hover;
      let mut picture = image(handle)
        .width(side)
        .height(side)
        .content_fit(iced::ContentFit::Cover);
      if immersive {
        picture = picture.border_radius(side / 2.0);
      }
      let under = container(picture)
        .padding(Padding {
          left: (center.x - side / 2.0).max(0.0),
          top: (center.y - lift - side / 2.0).max(0.0),
          ..Padding::ZERO
        })
        .width(Fill)
        .height(bar::HEIGHT);
      stack![under, shape, hitbox]
    }
    None => stack![shape, hitbox],
  };
  let element = element.width(Fill).height(bar::HEIGHT);
  (element.into(), Some(ring.into()))
}

/// Right fade of the titles: `mask-image` over the last 24 px, rendered by a gradient of the
/// bar background placed over it.
fn fade_right<'a>(color: Color) -> Element<'a, Message> {
  let linear = gradient::Linear::new(Radians(std::f32::consts::FRAC_PI_2))
    .add_stop(0.0, Color { a: 0.0, ..color })
    .add_stop(1.0, color);
  container(space())
    .width(bar::FADE)
    .height(Fill)
    .style(move |_| container::Style::default().background(Gradient::Linear(linear)))
    .into()
}

/// Buttons `commands` of the current track, each with its tooltip.
fn track_buttons<'a>(
  app: &App,
  roles: Roles,
  track: &Track,
  commands: Vec<TrackCommand>,
) -> Vec<Element<'a, Message>> {
  let favorite = app.data.is_favorite(track);
  let blocked = app.data.is_track_blocked(track);
  commands
    .into_iter()
    .map(|command| {
      let button = |glyph| {
        pill(
          app,
          roles,
          glyph,
          ui(UiMessage::CurrentCommand(command.clone())),
          false,
        )
      };
      match command {
        TrackCommand::ToggleFavorite => tip(
          named(
            "bar-like",
            button(if favorite {
              icons::FAVORITE_FILLED
            } else {
              icons::FAVORITE
            }),
          ),
          app.i18n.t(tips::favorite(favorite)),
        ),
        TrackCommand::BlockTrack => tip(
          named(
            "bar-block",
            pill(
              app,
              roles,
              icons::MIX_DISLIKE,
              ui(UiMessage::CurrentCommand(command.clone())),
              blocked,
            ),
          ),
          app.i18n.t(tips::dislike(blocked)),
        ),
        TrackCommand::Rename => tip(
          named("bar-rename", button(icons::EDIT)),
          app.i18n.t(tips::RENAME),
        ),
        TrackCommand::Download => tip(
          named("bar-download", button(icons::DOWNLOAD)),
          app.i18n.t(tips::DOWNLOAD),
        ),
        _ => tip(
          named("bar-share", button(icons::SHARE)),
          app.i18n.t(tips::SHARE),
        ),
      }
    })
    .collect()
}

/// Title line: one line, medium weight.
fn title_line<'a>(label: String, size: f32, roles: Roles) -> Element<'a, Message> {
  container(
    text(label)
      .size(size)
      .font(fonts::MEDIUM)
      .line_height(LineHeight::Relative(bar::LINE_HEIGHT))
      .wrapping(text::Wrapping::None),
  )
  .style(move |_| container::Style::default().color(roles.on_surface))
  .into()
}

/// Artist line: one link per artist.
fn artist_line<'a>(i18n: &I18n, track: &Track, size: f32, roles: Roles) -> Element<'a, Message> {
  container(artist_links(
    i18n,
    track.artist.as_deref().unwrap_or(""),
    size,
    |name| Message::Ui(UiMessage::OpenArtist(name)),
  ))
  .style(move |_| container::Style::default().color(roles.variant))
  .into()
}

fn left_column<'a>(app: &'a App, roles: Roles, layout: BarLayout) -> Element<'a, Message> {
  let Some(track) = app.player.current.as_ref() else {
    return space().into();
  };
  let room = layout.text_room();
  // The fade only covers a line that runs out of room: a title that fits stays whole.
  let shown_title = app.i18n.name(track.title_text());
  let cut = text_width(shown_title, tokens::text::PLAYBAR_TITLE, fonts::MEDIUM) > room
    || text_width(
      app.i18n.name(track.artist.as_deref().unwrap_or("")),
      bar::ARTIST_TEXT,
      fonts::UI,
    ) > room;
  let mut buttons = track_buttons(app, roles, track, layout.actions);
  if layout.more {
    buttons.push(more_button(app, roles));
  }
  let title = title_line(shown_title.to_string(), tokens::text::PLAYBAR_TITLE, roles);
  let artist = artist_line(&app.i18n, track, bar::ARTIST_TEXT, roles);
  let lines = column![title, artist].spacing(bar::META_GAP).clip(true);
  let meta = if app.immersive_active() {
    container(lines)
  } else {
    let fade = cut.then(|| {
      container(fade_right(roles.panel))
        .width(Fill)
        .height(Fill)
        .align_right(Fill)
    });
    let mut layers = stack![lines].width(Fill);
    if let Some(fade) = fade {
      layers = layers.push(fade);
    }
    container(layers)
  }
  .width(Fill)
  .padding(Padding {
    right: bar::META_PADDING_RIGHT,
    ..Padding::ZERO
  })
  .clip(true);
  // The cover is drawn over the bar: here, its place in the row.
  let slot = space().width(bar::COVER).height(bar::COVER);
  let content = focusable(
    row![slot, meta]
      .extend(buttons)
      .spacing(bar::LEFT_GAP)
      .align_y(Vertical::Center),
  )
  .on_context(|position| Message::Ui(UiMessage::CurrentMenu(position)));
  container(content)
    .padding(Padding {
      left: bar::LEFT_PADDING,
      ..Padding::ZERO
    })
    .into()
}

/// Width of the central column: `clamp(340px, 40vw, 580px)`.
fn center_width(window: f32) -> f32 {
  (window * bar::CENTER_VIEWPORT_SHARE).clamp(bar::CENTER_MIN, bar::CENTER_MAX)
}

/// Play button content: the glyph, or while waiting the glyph that fades (opacity and scale 0.65) under the spinner
/// `#playbar-spinner`. Without waiting, the glyph alone.
fn play_content<'a>(
  app: &App,
  roles: Roles,
  glyph: &'a str,
  morph: Option<f32>,
) -> Element<'a, Message> {
  let wait = &app.play_wait;
  let hidden = wait.icon_hidden(app.now);
  let spinner_start = wait.spinner_since().filter(|_| wait.spinner_shown(app.now));
  let label = roles.on_primary;
  if hidden <= 0.0 && spinner_start.is_none() {
    return container(play_icon(glyph, morph, label, 1.0))
      .center(Fill)
      .into();
  }
  let faded = Color {
    a: label.a * (1.0 - hidden),
    ..label
  };
  let scale = 1.0 - (1.0 - tokens::shape_spinner::PLAY_ICON_SCALE) * hidden;
  let mut layers = stack![
    container(
      container(play_icon(glyph, morph, faded, scale))
        .style(move |_| container::Style::default().color(faded))
    )
    .center(Fill)
  ];
  if spinner_start.is_some() {
    // `.btn-play-pause .m3-btn-shape-spinner`: `on-primary`.
    layers = layers.push(
      container(spinner::shape_spinner(
        tokens::shape_spinner::PLAY_SIZE,
        app.shape_pose(),
        roles.on_primary,
      ))
      .center(Fill),
    );
  }
  layers.width(Fill).height(Fill).into()
}

/// `#play-icon`: the SVG icon at rest; during the transformation of `d`, the two interpolated paths. The SVG icon
/// ignores `scale` (as before), the interpolated drawing follows it.
fn play_icon<'a>(
  glyph: &'a str,
  morph: Option<f32>,
  color: Color,
  scale: f32,
) -> Element<'a, Message> {
  match morph {
    Some(morph) => canvas_widget(MorphIcon {
      morph,
      color,
      size: tokens::PLAY_ICON_SIZE * scale,
    })
    .width(tokens::PLAY_ICON_SIZE)
    .height(tokens::PLAY_ICON_SIZE)
    .into(),
    None => icons::glyph(glyph, 16.0 * scale),
  }
}

fn transport<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  // `updatePlayPauseButton`: while waiting, the button takes the `.playing` look right away.
  let waiting = app.player.loading || app.playback.buffering;
  let playing = app.playback.is_playing || waiting;
  let play_glyph = if playing { icons::PAUSE } else { icons::PLAY };
  let play_message = player(PlayerMessage::TogglePlay);
  // `transition: width, border-radius 200ms jelly` and `d` 400 ms from the displayed value.
  let pose = app.playbar_motion.button.pose(playing, app.now);
  let play = container(tip(
    named(
      "bar-play",
      control_with(
        play_content(app, roles, play_glyph, pose.morph),
        play_message,
        pose.width,
        bar::PLAY_HEIGHT,
        pose.radius,
        None,
        play_style(roles, pose.radius),
      ),
    ),
    app.i18n.t(tips::play(playing)),
  ))
  .center_x(bar::PLAY_WRAPPER_WIDTH)
  .center_y(bar::PLAY_HEIGHT);
  let skip = |glyph, id, message, label: &str| {
    tip(
      named(
        id,
        control(
          glyph,
          message,
          bar::SKIP,
          bar::SKIP,
          bar::SKIP / 2.0,
          roles.on_surface,
          skip_style(roles, app.ui.controls.mix(glyph, app.now)),
        ),
      ),
      app.i18n.t(label),
    )
  };
  // 40 px cells for the 2 px rings: the next gap loses 2 px on each side.
  let edge = bar::CONTROL_GAP + bar::SKIP_MARGIN - bar::RING;
  row![
    tip(
      named(
        "bar-shuffle",
        toggle(
          app,
          roles,
          icons::SHUFFLE,
          app.player.shuffle,
          player(PlayerMessage::ToggleShuffle)
        )
      ),
      app.i18n.t(tips::shuffle(app.player.shuffle))
    ),
    space().width(edge),
    skip(
      icons::PREVIOUS,
      "bar-previous",
      player(PlayerMessage::Prev),
      tips::PREVIOUS
    ),
    space().width(bar::CONTROL_GAP),
    play,
    space().width(bar::CONTROL_GAP),
    skip(
      icons::NEXT,
      "bar-next",
      player(PlayerMessage::Next),
      tips::NEXT
    ),
    space().width(edge),
    tip(
      named(
        "bar-repeat",
        toggle(
          app,
          roles,
          icons::REPEAT,
          app.player.repeat,
          player(PlayerMessage::ToggleRepeat)
        )
      ),
      app.i18n.t(tips::repeat(app.player.repeat))
    ),
  ]
  .align_y(Vertical::Center)
  .height(bar::PLAY_HEIGHT)
  .into()
}

fn time_label<'a>(seconds: f32, color: Color) -> Element<'a, Message> {
  container(
    text(format_duration(f64::from(seconds)))
      .size(bar::TIME_TEXT)
      .color(color),
  )
  .center_x(bar::TIME_WIDTH)
  .into()
}

fn center_column<'a>(app: &'a App, roles: Roles, width: f32) -> Element<'a, Message> {
  let (duration, shown) = scrub_extent(app);
  let scrubber = Scrubber {
    duration,
    progress: app.scrub_progress(duration, shown),
    phase: app.wave_phase(),
    wavy: !crate::motion::perf(),
    primary: roles.primary,
    track: roles.on_surface,
    squash: 1.0,
  };
  // Elapsed time and duration always shown, without hiding at rest (requested by Hugo, former `autohide` setting).
  let label_color = roles.outline;
  let timeline = row![
    time_label(shown, label_color),
    canvas_widget(scrubber)
      .width(Fill)
      .height(bar::SCRUBBER_HEIGHT),
    time_label(duration, label_color),
  ]
  .spacing(bar::TIME_GAP)
  .align_y(Vertical::Center);
  column![container(transport(app, roles)).center_x(Fill), timeline]
    .spacing(bar::CENTER_GAP)
    .padding(Padding {
      top: bar::CENTER_PADDING_TOP,
      bottom: bar::CENTER_PADDING_BOTTOM,
      ..Padding::ZERO
    })
    .width(width)
    .into()
}

/// Diameter of the participant count badge.
const JAM_BADGE: f32 = 14.0;
const JAM_BADGE_TEXT: f32 = 10.0;

/// "Jam" button: lit when the panel is open or a jam is active, participant count badge during a jam.
fn jam_button<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let count = app.jam.as_ref().map_or(0, |jam| jam.participants.len());
  let base = named(
    "bar-jam",
    pill(
      app,
      roles,
      icons::JAM,
      Message::Jam(JamMessage::TogglePanel),
      app.ui.jam_panel.open || app.jam.is_some(),
    ),
  );
  if count == 0 {
    return tip(base, jam_label(app));
  }
  let badge = container(
    text(count.to_string())
      .size(JAM_BADGE_TEXT)
      .font(fonts::BOLD)
      .color(roles.on_primary),
  )
  .center(JAM_BADGE)
  .style(move |_| {
    container::Style::default()
      .background(roles.primary)
      .border(border::rounded(JAM_BADGE / 2.0))
  });
  let layers = stack![
    base,
    container(badge)
      .width(Fill)
      .height(Fill)
      .align_right(Fill)
      .align_top(Fill)
  ];
  tip(layers.into(), jam_label(app))
}

/// Label of the Jam button, with the number of participants during a jam.
fn jam_label(app: &App) -> String {
  match app.jam.as_ref().map_or(0, |jam| jam.participants.len()) {
    0 => app.i18n.t(tips::JAM),
    count => app
      .i18n
      .t(tips::JAM_LIVE)
      .replace("{count}", &count.to_string()),
  }
}

/// Right column with the controls `shown`. In the expanded player (`expanded`), the queue and lyrics buttons leave the
/// pane first (the column lives under it), and the expand chevron has no place.
fn right_column<'a>(
  app: &'a App,
  roles: Roles,
  shown: Controls,
  volume_width: f32,
  expanded: bool,
) -> Element<'a, Message> {
  let mut right = Row::new().spacing(bar::RIGHT_GAP).align_y(Vertical::Center);
  if shown.bars {
    let bars = MiniBarsCanvas {
      heights: viz::mini_bars(&app.visuals.freq),
      color: Color::WHITE,
    };
    right = right.push(
      canvas_widget(bars)
        .width(bar::MINI_BARS_WIDTH)
        .height(viz::MINI_HEIGHT),
    );
  }
  // In the expanded player the column is under the pane: its buttons leave the pane, and none is lit.
  let side_pill = |glyph: &'static str, view: SidePanel, message: Message| {
    let (message, lit) = if expanded {
      (ui(UiMessage::ExpandedSide(view)), false)
    } else {
      (message, app.side_shown() == view)
    };
    pill(app, roles, glyph, message, lit)
  };
  let (queue_label, queue_message) = queue_button_spec();
  let queue = tip(
    named(
      "bar-queue",
      side_pill(icons::QUEUE_LIST, SidePanel::Next, queue_message),
    ),
    app.i18n.t(queue_label),
  );
  let lyrics = tip(
    named(
      "bar-lyrics",
      side_pill(
        icons::MUSIC_NOTE,
        SidePanel::Lyrics,
        ui(UiMessage::Side(SidePanel::Lyrics)),
      ),
    ),
    app.i18n.t(tips::LYRICS),
  );
  let audio = tip(
    named(
      "bar-audio",
      pill(
        app,
        roles,
        icons::TUNE,
        Message::AudioPrefs(crate::audio_prefs::AudioMessage::Open),
        false,
      ),
    ),
    app.i18n.t(tips::AUDIO),
  );
  let muted = app.data.muted || app.data.volume <= 0.0;
  let mute = tip(
    named(
      "bar-mute",
      pill(
        app,
        roles,
        if muted {
          icons::VOLUME_OFF
        } else {
          icons::VOLUME_UP
        },
        player(PlayerMessage::ToggleMute),
        false,
      ),
    ),
    app.i18n.t(tips::mute(muted)),
  );
  let volume = mouse_area(
    canvas_widget(VolumeSlider {
      value: if muted { 0.0 } else { app.data.volume },
      primary: roles.primary,
      track: roles.on_surface,
    })
    .width(volume_width)
    .height(bar::VOLUME_HEIGHT),
  )
  .on_scroll(|delta| {
    let y = match delta {
      mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => y,
    };
    player(PlayerMessage::VolumeBy(y))
  });
  if shown.private {
    right = right.push(tip(
      named(
        "bar-private",
        pill(app, roles, icons::PRIVATE, private_switch(false), true),
      ),
      app.i18n.t(PRIVATE_ON),
    ));
  }
  if shown.expand {
    right = right.push(tip(
      named(
        "bar-expand",
        pill(
          app,
          roles,
          icons::PL_CHEVRON_UP,
          ui(UiMessage::ExpandPlayer),
          false,
        ),
      ),
      app.i18n.t(tips::EXPAND_PLAYER),
    ));
  }
  if shown.jam {
    right = right.push(jam_button(app, roles));
  }
  right = right.push(queue).push(lyrics);
  if shown.audio {
    right = right.push(audio);
  }
  let right = right.push(
    row![mute, volume]
      .spacing(bar::VOLUME_GAP)
      .align_y(Vertical::Center),
  );
  container(right)
    .padding(Padding {
      right: bar::RIGHT_PADDING,
      ..Padding::ZERO
    })
    .width(Length::FillPortion(1))
    .align_right(Fill)
    .into()
}

/// Barre de lecture.
pub fn player_bar(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let layout = layout_of(app);
  // Equal side columns, unless the title or the controls of a narrow bar push the center aside.
  let left_length = if (layout.left - layout.right).abs() < 0.5 {
    Length::FillPortion(1)
  } else {
    Length::Fixed(layout.left.max(0.0))
  };
  let center = center_column(app, roles, layout.center);
  let right = right_column(app, roles, layout.controls, layout.volume, false);
  let line = row![
    container(left_column(app, roles, layout)).width(left_length),
    center,
    right,
  ]
  .spacing(bar::COLUMN_GAP)
  .align_y(Vertical::Center)
  .height(bar::ROW_HEIGHT);
  let immersive = app.immersive_active();
  let panel_alpha = app.immersive_panel_alpha();
  let base = container(line)
    .padding(Padding {
      top: bar::PADDING_TOP,
      right: bar::PADDING_X,
      bottom: 0.0,
      left: bar::PADDING_X,
    })
    .width(Fill)
    .height(bar::HEIGHT)
    .style(move |_| bar_surface(roles, immersive, panel_alpha));
  // Cover center: 36 CSS px from the left line, in the middle of the grid line.
  let center = Point::new(
    bar::PADDING_X + bar::LEFT_PADDING + bar::COVER / 2.0,
    bar::PADDING_TOP + bar::ROW_HEIGHT / 2.0,
  );
  let (cover, ring): (Option<Element<'_, Message>>, Option<Element<'_, Message>>) =
    match app.player.current.as_ref() {
      Some(track) => {
        let (cover, ring) = current_cover(app, track, roles, center);
        (Some(cover), ring)
      }
      None => (None, None),
    };
  // Clip at the edges of the bar: the image lifted by hover and its mask must not overflow. Without a track, no child
  // is added: `Stack` opens one layer per child, and an empty layer at the bounds of the bar placed just above a
  // full-screen layer becomes the merge target of `iced_graphics::layer::Stack::merge` (`target_index = current`, layer.rs:178); the
  // quads of the following layers (veil and modal background) then inherit the bounds of the bar and are cut.
  let clipped = match cover {
    Some(cover) => stack![base, cover]
      .width(Fill)
      .height(bar::HEIGHT)
      .clip(true)
      .into(),
    None => Element::from(base),
  };
  let bar = match ring {
    Some(ring) => stack![clipped, ring].width(Fill).height(bar::HEIGHT),
    None => stack![clipped].width(Fill).height(bar::HEIGHT),
  };
  // A press nothing else captured (background, cover, title block) expands the player; buttons, links, the
  // scrubber and the volume slider capture theirs. Without a track there is nothing to expand.
  if app.player.current.is_some() {
    mouse_area(bar).on_press(ui(UiMessage::ExpandPlayer)).into()
  } else {
    bar.into()
  }
}

/// Background of the playback bar and of the expanded one: translucent with a thin border in immersive mode.
fn bar_surface(roles: Roles, immersive: bool, panel_alpha: f32) -> container::Style {
  if immersive {
    container::Style::default()
      .background(Color {
        a: (panel_alpha * 1.15).min(0.92),
        ..roles.panel
      })
      .border(border::Border {
        color: Color {
          a: 0.08,
          ..roles.on_surface
        },
        width: 1.0,
        ..border::Border::default()
      })
  } else {
    container::Style::default().background(roles.panel)
  }
}

/// Chevron that closes the expanded player.
pub fn collapse_button<'a>(app: &App) -> Element<'a, Message> {
  tip_at(
    named(
      "panel-collapse",
      pill(
        app,
        Roles::of(app),
        icons::PL_CHEVRON_DOWN,
        ui(UiMessage::CollapsePlayer),
        false,
      ),
    ),
    app.i18n.t(tips::COLLAPSE_PLAYER),
    iced::widget::tooltip::Position::Bottom,
  )
}

/// "Keep for this track" of the expanded player, lit while pinned.
pub fn track_pin_button<'a>(app: &App) -> Element<'a, Message> {
  let pinned = app.track_sound_pinned();
  let glyph = if pinned {
    icons::CTX_PIN_FILLED
  } else {
    icons::CTX_PIN
  };
  tip_at(
    named(
      "track-pin",
      pill(
        app,
        Roles::of(app),
        glyph,
        Message::AudioPrefs(AudioMessage::PinTrackSound),
        pinned,
      ),
    ),
    app.i18n.t("Keep for this track"),
    iced::widget::tooltip::Position::Bottom,
  )
}

/// Margin on each side of the title block and of the track buttons of the expanded bar.
const EXPANDED_EDGE: f32 = tokens::css(18.0);
/// Height of the centered title block above the bar row of the expanded player.
const EXPANDED_META_HEIGHT: f32 = tokens::css(64.0);
/// Below this window width the three columns of the bar no longer fit side by side: the controls go on two rows.
const EXPANDED_NARROW: f32 = tokens::css(1100.0);

fn expanded_narrow(window: Size) -> bool {
  window.width < EXPANDED_NARROW
}

/// Height of [`expanded_bar`] in a window of this size.
#[must_use]
pub fn expanded_bar_height(window: Size) -> f32 {
  let rows = if expanded_narrow(window) {
    bar::ROW_HEIGHT + bar::PILL + tokens::css(8.0)
  } else {
    bar::ROW_HEIGHT
  };
  EXPANDED_META_HEIGHT + rows
}

/// Bottom of the expanded player: title and artist centered, then the same controls as the bar (track buttons,
/// transport and line, panels and volume), on the bar background.
pub fn expanded_bar(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let Some(track) = app.player.current.as_ref() else {
    return space().into();
  };
  let window = app.window.layout_size().unwrap_or(DEFAULT_WINDOW);
  let center = center_width(window.width);
  // The same rule as in the bar, for the room of the right column here.
  let room = window.width - 2.0 * bar::PADDING_X;
  let room = if expanded_narrow(window) {
    (room - bar::COLUMN_GAP) / 2.0
  } else {
    (room - 2.0 * bar::COLUMN_GAP - center) / 2.0
  };
  let private = app.settings.private_listening;
  let controls = visible_controls(room, true, mini_bars_on(app), private);
  let max = (window.width - 2.0 * EXPANDED_EDGE).clamp(0.0, tokens::css(760.0));
  let size = tokens::text::PLAYBAR_TITLE * 1.25;
  let title = app.i18n.name(track.title_text());
  let title = ellipsize(title, size, fonts::MEDIUM, max);
  let meta = column![
    container(title_line(title, size, roles)).center_x(Fill),
    container(
      container(artist_line(&app.i18n, track, bar::ARTIST_TEXT * 1.1, roles)).max_width(max)
    )
    .center_x(Fill),
  ]
  .spacing(bar::META_GAP)
  .padding(Padding {
    top: bar::PADDING_TOP * 2.0,
    ..Padding::ZERO
  })
  .height(EXPANDED_META_HEIGHT);
  let buttons = Row::with_children(track_buttons(app, roles, track, current_commands(track)))
    .spacing(tokens::css(2.0))
    .align_y(Vertical::Center);
  let buttons = container(buttons)
    .width(Length::FillPortion(1))
    .padding(Padding {
      left: EXPANDED_EDGE,
      ..Padding::ZERO
    })
    .clip(true);
  let lines: Element<'_, Message> = if expanded_narrow(window) {
    // Transport and line on their own row, buttons and panels below.
    let right = right_column(app, roles, controls, bar::VOLUME_WIDTH, true);
    let edges = row![buttons, right]
      .spacing(bar::COLUMN_GAP)
      .align_y(Vertical::Center)
      .height(bar::PILL + tokens::css(8.0));
    column![
      container(center_column(app, roles, center)).center_x(Fill),
      edges
    ]
    .into()
  } else {
    row![
      buttons,
      center_column(app, roles, center),
      right_column(app, roles, controls, bar::VOLUME_WIDTH, true),
    ]
    .spacing(bar::COLUMN_GAP)
    .align_y(Vertical::Center)
    .height(bar::ROW_HEIGHT)
    .into()
  };
  let immersive = app.immersive_active();
  let panel_alpha = app.immersive_panel_alpha();
  container(column![meta, lines])
    .padding(Padding {
      right: bar::PADDING_X,
      left: bar::PADDING_X,
      ..Padding::ZERO
    })
    .width(Fill)
    .style(move |_| bar_surface(roles, immersive, panel_alpha))
    .into()
}

/// Progress bar `#squiggly-canvas`: wavy line up to the thumb,
/// straight track after it, 7.5 x 24 px thumb. Click and drag seek within the track.
pub(super) struct Scrubber {
  pub(super) duration: f32,
  /// Displayed share of the track (`scrubProgress`), after following the position.
  pub(super) progress: f32,
  /// Phase de l'onde en radians (`scrubPhase`, `App::wave_phase`).
  pub(super) phase: f32,
  /// Wave (false under `body.no-wavy`, set by `body.perf`) or straight line.
  pub(super) wavy: bool,
  pub(super) primary: Color,
  pub(super) track: Color,
  /// Vertical squash of the drawing (1 in the bar; compact mode: 18 px canvas for a 40 px bitmap).
  pub(super) squash: f32,
}

/// Canvas margins: `padLeft = padRight = 5.5`, in CSS pixels.
const SCRUB_PAD: f32 = 5.5;
const WAVE_AMPLITUDE: f32 = 5.0;
const WAVE_LENGTH: f32 = 42.0;
const WAVE_WIDTH: f32 = 9.5;
const TRACK_WIDTH: f32 = 11.0;
const KNOB_REST: (f32, f32) = (7.5, 24.0);
const KNOB_DRAG: (f32, f32) = (9.0, 32.0);
/// `updateProgressKnobUI`: `no-knob` unless `riff_progress_knob` is `true`. No native setting
/// for this key: the thumb stays disabled, as in a fresh Riff, including during a drag.
const SHOW_KNOB: bool = false;

#[derive(Default)]
pub(super) struct DragState {
  dragging: bool,
}

impl Scrubber {
  /// Instant targeted by the abscissa `x` (screen pixels) in the canvas: `updateScrubberPositionFromEvent`.
  fn time_at(&self, x: f32, width: f32) -> f32 {
    let pad = tokens::css(SCRUB_PAD);
    let span = width - 2.0 * pad;
    let position = if span > 0.0 { (x - pad) / span } else { 0.0 };
    position.clamp(0.0, 1.0) * self.duration
  }
}

impl canvas::Program<Message> for Scrubber {
  type State = DragState;

  fn update(
    &self,
    state: &mut DragState,
    event: &Event,
    bounds: Rectangle,
    cursor: mouse::Cursor,
  ) -> Option<canvas::Action<Message>> {
    match event {
      Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        if self.duration > 0.0 && cursor.is_over(bounds) =>
      {
        let at = cursor.position_in(bounds)?;
        state.dragging = true;
        Some(
          canvas::Action::publish(player(PlayerMessage::SeekPreview(
            self.time_at(at.x, bounds.width),
          )))
          .and_capture(),
        )
      }
      Event::Mouse(mouse::Event::CursorMoved { position }) if state.dragging => {
        Some(canvas::Action::publish(player(PlayerMessage::SeekPreview(
          self.time_at(position.x - bounds.x, bounds.width),
        ))))
      }
      Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.dragging => {
        state.dragging = false;
        Some(canvas::Action::publish(player(PlayerMessage::SeekRelease)))
      }
      _ => None,
    }
  }

  fn draw(
    &self,
    state: &DragState,
    renderer: &Renderer,
    _theme: &Theme,
    bounds: Rectangle,
    _cursor: mouse::Cursor,
  ) -> Vec<Geometry> {
    let mut frame = Frame::new(renderer, bounds.size());
    // Riff's drawing is in CSS pixels: one scale is enough to go to screen pixels.
    frame.scale_nonuniform(Vector::new(tokens::ZOOM, tokens::ZOOM * self.squash));
    let width = bounds.width / tokens::ZOOM;
    let height = bounds.height / (tokens::ZOOM * self.squash);
    let center_y = height / 2.0;
    let progress = self.progress.clamp(0.0, 1.0);
    let (knob_width, knob_height) = if state.dragging { KNOB_DRAG } else { KNOB_REST };
    let knob_radius = knob_width / 2.0;
    let track_width = (width - 2.0 * SCRUB_PAD).max(0.0);
    let knob_x = (SCRUB_PAD + progress * track_width).clamp(SCRUB_PAD, width - SCRUB_PAD);
    let wave_end = if SHOW_KNOB {
      knob_x - knob_width / 2.0 - 4.5 - 9.5 / 2.0
    } else {
      knob_x
    };
    let rest_start = if SHOW_KNOB {
      knob_x + knob_width / 2.0 + 4.0
    } else {
      knob_x
    };
    let rest_end = width - SCRUB_PAD;
    if rest_start < rest_end - 1.0 {
      let rest = Path::line(
        Point::new(rest_start, center_y),
        Point::new(rest_end, center_y),
      );
      frame.stroke(
        &rest,
        Stroke::default()
          .with_color(Color {
            a: 0.3,
            ..self.track
          })
          .with_width(TRACK_WIDTH * self.squash)
          .with_line_cap(LineCap::Round),
      );
    }
    if wave_end > SCRUB_PAD {
      let phase = self.phase % std::f32::consts::TAU;
      let wave_at = |x: f32| {
        let angle = (x - SCRUB_PAD) * std::f32::consts::TAU / WAVE_LENGTH + phase;
        Point::new(x, center_y + angle.sin() * WAVE_AMPLITUDE)
      };
      let wave = if self.wavy {
        Path::new(|path| {
          path.move_to(wave_at(SCRUB_PAD));
          let mut x = SCRUB_PAD + 2.0;
          while x <= wave_end {
            path.line_to(wave_at(x));
            x += 2.0;
          }
          path.line_to(wave_at(wave_end));
        })
      } else {
        Path::line(
          Point::new(SCRUB_PAD, center_y),
          Point::new(wave_end, center_y),
        )
      };
      frame.stroke(
        &wave,
        Stroke::default()
          .with_color(self.primary)
          .with_width(WAVE_WIDTH * self.squash)
          .with_line_cap(LineCap::Round)
          .with_line_join(LineJoin::Round),
      );
    }
    if SHOW_KNOB {
      let knob = Path::rounded_rectangle(
        Point::new(knob_x - knob_width / 2.0, center_y - knob_height / 2.0),
        Size::new(knob_width, knob_height),
        knob_radius.into(),
      );
      frame.fill(&knob, self.primary);
    }
    vec![frame.into_geometry()]
  }

  fn mouse_interaction(
    &self,
    state: &DragState,
    bounds: Rectangle,
    cursor: mouse::Cursor,
  ) -> mouse::Interaction {
    if state.dragging {
      mouse::Interaction::Grabbing
    } else if cursor.is_over(bounds) {
      mouse::Interaction::Pointer
    } else {
      mouse::Interaction::default()
    }
  }
}

/// Curseur de volume `.sl` : segment actif, segment
/// inactive at 16 % `on-surface` and 6 x 28 px thumb, separated by 5 px.
struct VolumeSlider {
  value: f32,
  primary: Color,
  track: Color,
}

impl VolumeSlider {
  /// `value` of the `input[type=range]` for the abscissa `x` (screen pixels): 6 px thumb.
  fn value_at(x: f32, width: f32) -> f32 {
    let handle = tokens::css(6.0);
    let span = width - handle;
    let raw = if span > 0.0 {
      (x - handle / 2.0) / span
    } else {
      0.0
    };
    (raw.clamp(0.0, 1.0) * 100.0).round() / 100.0
  }
}

/// Everything the volume slider drawing depends on, as bit patterns (cursor and drag do not change it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VolumeKey {
  value: u32,
  colors: [u32; 8],
  size: [u32; 2],
}

impl VolumeKey {
  fn new(value: f32, primary: Color, track: Color, size: Size) -> Self {
    Self {
      value: value.to_bits(),
      colors: [
        primary.r, primary.g, primary.b, primary.a, track.r, track.g, track.b, track.a,
      ]
      .map(f32::to_bits),
      size: [size.width, size.height].map(f32::to_bits),
    }
  }
}

fn volume_key_changed(previous: Option<VolumeKey>, next: VolumeKey) -> bool {
  previous != Some(next)
}

#[derive(Default)]
struct VolumeState {
  drag: DragState,
  cache: canvas::Cache,
  key: Cell<Option<VolumeKey>>,
}

impl canvas::Program<Message> for VolumeSlider {
  type State = VolumeState;

  fn update(
    &self,
    state: &mut VolumeState,
    event: &Event,
    bounds: Rectangle,
    cursor: mouse::Cursor,
  ) -> Option<canvas::Action<Message>> {
    match event {
      Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if cursor.is_over(bounds) => {
        let at = cursor.position_in(bounds)?;
        state.drag.dragging = true;
        Some(
          canvas::Action::publish(player(PlayerMessage::Volume(Self::value_at(
            at.x,
            bounds.width,
          ))))
          .and_capture(),
        )
      }
      Event::Mouse(mouse::Event::CursorMoved { position }) if state.drag.dragging => {
        Some(canvas::Action::publish(player(PlayerMessage::Volume(
          Self::value_at(position.x - bounds.x, bounds.width),
        ))))
      }
      Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.drag.dragging => {
        state.drag.dragging = false;
        Some(canvas::Action::request_redraw())
      }
      _ => None,
    }
  }

  fn draw(
    &self,
    state: &VolumeState,
    renderer: &Renderer,
    _theme: &Theme,
    bounds: Rectangle,
    _cursor: mouse::Cursor,
  ) -> Vec<Geometry> {
    let key = VolumeKey::new(self.value, self.primary, self.track, bounds.size());
    if volume_key_changed(state.key.get(), key) {
      state.cache.clear();
      state.key.set(Some(key));
    }
    vec![state.cache.draw(renderer, bounds.size(), |frame| {
      frame.scale(tokens::ZOOM);
      let width = bounds.width / tokens::ZOOM;
      let height = bounds.height / tokens::ZOOM;
      // `sync`: the visual position starts at 6 % so the thumb does not touch the edge.
      let visual = if self.value > 0.0 {
        0.06 + self.value.clamp(0.0, 1.0) * 0.94
      } else {
        0.0
      };
      let center = (width - 6.0) * visual + 3.0;
      let active = (center - 8.0).max(0.0);
      let inactive = (width - center - 8.0).max(0.0);
      let (top, bar_height) = (6.0 * height / 28.0, 16.0 * height / 28.0);
      let radius = |left: f32, right: f32| border::Radius {
        top_left: left,
        top_right: right,
        bottom_right: right,
        bottom_left: left,
      };
      frame.fill(
        &Path::rounded_rectangle(
          Point::new(0.0, top),
          Size::new(active, bar_height),
          radius(8.0, 3.0),
        ),
        self.primary,
      );
      frame.fill(
        &Path::rounded_rectangle(
          Point::new(width - inactive, top),
          Size::new(inactive, bar_height),
          radius(3.0, 8.0),
        ),
        Color {
          a: 0.16,
          ..self.track
        },
      );
      frame.fill(
        &Path::rounded_rectangle(
          Point::new(center - 3.0, 0.0),
          Size::new(6.0, height),
          3.0.into(),
        ),
        self.primary,
      );
    })]
  }

  fn mouse_interaction(
    &self,
    state: &VolumeState,
    bounds: Rectangle,
    cursor: mouse::Cursor,
  ) -> mouse::Interaction {
    if state.drag.dragging {
      mouse::Interaction::Grabbing
    } else if cursor.is_over(bounds) {
      mouse::Interaction::Pointer
    } else {
      mouse::Interaction::default()
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn track(platform: &str) -> Track {
    Track {
      platform: Some(platform.to_string()),
      ..Track::default()
    }
  }

  #[test]
  fn the_favorite_button_keeps_one_hover_key_for_both_hearts() {
    // The pointer stays on the button after the click: the hover must not restart from zero with the other icon (CSS `:hover`).
    assert_eq!(
      hover_key(icons::FAVORITE_FILLED),
      hover_key(icons::FAVORITE)
    );
    assert_ne!(hover_key(icons::EDIT), hover_key(icons::FAVORITE));
  }

  #[test]
  fn the_player_bar_downloads_between_rename_and_share() {
    assert_eq!(
      current_commands(&track("ytmusic")),
      [
        TrackCommand::ToggleFavorite,
        TrackCommand::BlockTrack,
        TrackCommand::Rename,
        TrackCommand::Download,
        TrackCommand::Share
      ]
    );
  }

  #[test]
  fn the_player_bar_hides_the_download_of_a_local_track() {
    let commands = current_commands(&track("local"));
    assert!(!commands.contains(&TrackCommand::Download));
    assert_eq!(commands.len(), 4);
  }

  #[test]
  fn the_player_bar_puts_dislike_right_after_the_heart() {
    for platform in ["ytmusic", "local"] {
      let commands = current_commands(&track(platform));
      assert_eq!(commands[0], TrackCommand::ToggleFavorite);
      assert_eq!(commands[1], TrackCommand::BlockTrack);
    }
  }

  #[test]
  fn the_bar_is_96_css_pixels_high_and_its_columns_fill_the_measured_width() {
    // `layout.json`, `playbar.px.h`: 90.72 screen px.
    assert!((bar::HEIGHT - 90.72).abs() < 1e-3);
    // 1920 px: 2 x 17.01 margin, 2 x 15.12 gap, central column of 548.1 px.
    let side = (1920.0 - 2.0 * bar::PADDING_X - 2.0 * bar::COLUMN_GAP - bar::CENTER_MAX) / 2.0;
    assert!((side - 653.8).abs() < 0.1, "{side}");
  }

  /// Widths of a laptop screen, from 1366 x 768 at 150 % to a full HD one.
  const SCREENS: [f32; 5] = [911.0, 1024.0, 1280.0, 1366.0, 1920.0];

  #[test]
  fn the_title_and_the_volume_come_first_and_nothing_overlaps() {
    for window in SCREENS {
      let layout = bar_layout(
        window,
        Some(current_commands(&track("ytmusic"))),
        true,
        false,
      );
      let gaps = 2.0 * bar::PADDING_X + 2.0 * bar::COLUMN_GAP;
      let used = gaps + layout.left + layout.center + layout.right;
      assert!(used <= window + 1e-3, "{window}: {layout:?}");
      let buttons = layout.actions.len() + usize::from(layout.more);
      assert!(
        layout.left + 1e-3 >= left_width(buttons),
        "{window}: {layout:?}"
      );
      assert!(
        right_width(layout.controls, layout.volume) <= layout.right + 1e-3,
        "{window}: {layout:?}"
      );
      assert!(layout.volume >= bar::VOLUME_MIN, "{window}: {layout:?}");
      assert!(layout.center >= bar::CENTER_MIN, "{window}: {layout:?}");
      let missing = layout.actions.len() < 5 || layout.controls.hides_button();
      assert_eq!(layout.more, missing, "{window}: {layout:?}");
    }
    let wide = bar_layout(
      1920.0,
      Some(current_commands(&track("ytmusic"))),
      true,
      false,
    );
    assert_eq!(wide.actions.len(), 5);
    assert!(!wide.more && wide.controls.bars && wide.controls.expand);
    assert!(wide.controls.audio && wide.controls.jam);
    assert_eq!(wide.volume, bar::VOLUME_WIDTH);
    assert_eq!(wide.left, wide.right);
  }

  #[test]
  fn the_narrowest_usual_window_still_has_no_overlap() {
    let layout = bar_layout(
      800.0,
      Some(current_commands(&track("ytmusic"))),
      true,
      false,
    );
    assert!(
      right_width(layout.controls, layout.volume) <= layout.right + 1e-3,
      "{layout:?}"
    );
    assert!(layout.left >= left_width(1) - bar::TITLE_ROOM, "{layout:?}");
  }

  #[test]
  fn the_private_listening_mark_takes_its_place_without_overlap() {
    for window in [800.0].into_iter().chain(SCREENS) {
      for commands in [None, Some(current_commands(&track("ytmusic")))] {
        let layout = bar_layout(window, commands, true, true);
        assert!(layout.controls.private, "{window}: {layout:?}");
        assert!(
          right_width(layout.controls, layout.volume) <= layout.right + 1e-3,
          "{window}: {layout:?}"
        );
      }
    }
  }

  #[test]
  fn without_a_track_no_button_is_lost_on_a_small_screen() {
    for window in SCREENS {
      let layout = bar_layout(window, None, false, false);
      assert!(!layout.controls.hides_button(), "{window}: {layout:?}");
      assert!(!layout.more && layout.left >= 0.0, "{window}: {layout:?}");
    }
  }

  #[test]
  fn the_track_buttons_leave_in_the_order_of_their_use() {
    use TrackCommand::{BlockTrack, Download, Rename, Share, ToggleFavorite};
    let commands = current_commands(&track("ytmusic"));
    let shown = [
      vec![],
      vec![ToggleFavorite],
      vec![ToggleFavorite, BlockTrack],
      vec![ToggleFavorite, BlockTrack, Download],
      // Display order, unchanged.
      vec![ToggleFavorite, BlockTrack, Download, Share],
    ];
    for (count, expected) in shown.into_iter().enumerate() {
      // Room for `count` buttons and the "..." one.
      let room = left_width(count + 1) + 0.1;
      let (actions, more) = visible_actions(room, commands.clone(), count == 4);
      assert_eq!((actions, more), (expected, true), "{count}");
    }
    let (actions, more) = visible_actions(left_width(5), commands.clone(), false);
    assert_eq!(
      (actions, more),
      (
        vec![ToggleFavorite, BlockTrack, Rename, Download, Share],
        false
      )
    );
    let (actions, more) = visible_actions(left_width(6), commands.clone(), true);
    assert_eq!((actions.len(), more), (5, true));
  }

  #[test]
  fn the_right_controls_leave_from_the_bars_to_the_jam() {
    let mut shown = visible_controls(1000.0, false, true, false);
    assert!(shown.bars && shown.expand && shown.audio && shown.jam);
    let mut left = Vec::new();
    while shown.jam {
      let next = visible_controls(
        right_width(shown, bar::VOLUME_WIDTH) - 1.0,
        false,
        true,
        false,
      );
      left.push((next.bars, next.expand, next.audio, next.jam));
      shown = next;
    }
    assert_eq!(
      left,
      [
        (false, true, true, true),
        (false, false, true, true),
        (false, false, false, true),
        (false, false, false, false),
      ]
    );
  }

  #[test]
  fn the_menu_of_the_current_track_offers_the_hidden_controls() {
    let mut app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    app.player.current = Some(track("ytmusic"));
    let labels = |app: &mut App| {
      app.update(ui(UiMessage::CurrentMenu(Point::ORIGIN)));
      let menu = app.menu.take().expect("the menu of the track");
      menu
        .items
        .into_iter()
        .map(|item| item.label)
        .collect::<Vec<_>>()
    };
    let extras = ["Expand player", "Audio settings", "Jam: listen together"];
    app.window.resized(Size::new(1920.0, 1080.0));
    let wide = labels(&mut app);
    assert!(!extras.iter().any(|extra| wide.contains(&extra.to_string())));
    app.window.resized(Size::new(911.0, 464.0));
    let narrow = labels(&mut app);
    assert_eq!(narrow[narrow.len() - 3..], extras);
    app.ui.expanded.open = true;
    assert_eq!(labels(&mut app), wide);
  }

  #[test]
  fn the_scrubber_maps_the_pointer_like_riff() {
    let scrubber = Scrubber {
      duration: 200.0,
      progress: 0.0,
      phase: 0.0,
      wavy: true,
      primary: Color::WHITE,
      track: Color::WHITE,
      squash: 1.0,
    };
    let width = 484.0 * tokens::ZOOM;
    let pad = tokens::css(SCRUB_PAD);
    assert_eq!(scrubber.time_at(-10.0, width), 0.0);
    assert_eq!(scrubber.time_at(width + 10.0, width), 200.0);
    assert!((scrubber.time_at(width / 2.0, width) - 100.0).abs() < 1e-3);
    assert!((scrubber.time_at(pad, width)).abs() < 1e-3);
  }

  #[test]
  fn the_volume_slider_rounds_to_one_hundredth() {
    let width = tokens::css(80.0);
    assert_eq!(VolumeSlider::value_at(0.0, width), 0.0);
    assert_eq!(VolumeSlider::value_at(width, width), 1.0);
    assert_eq!(VolumeSlider::value_at(width / 2.0, width), 0.5);
  }

  #[test]
  fn the_volume_slider_is_redrawn_only_when_value_color_or_size_changes() {
    let primary = Color::from_rgb(0.9, 0.2, 0.2);
    let track = Color::from_rgb(0.8, 0.8, 0.8);
    let size = Size::new(120.0, 28.0);
    let base = VolumeKey::new(0.5, primary, track, size);
    assert!(volume_key_changed(None, base));
    assert!(!volume_key_changed(
      Some(base),
      VolumeKey::new(0.5, primary, track, size)
    ));
    let others = [
      VolumeKey::new(0.51, primary, track, size),
      VolumeKey::new(0.5, Color::from_rgb(0.9, 0.2, 0.3), track, size),
      VolumeKey::new(0.5, primary, Color::from_rgb(0.7, 0.8, 0.8), size),
      VolumeKey::new(0.5, primary, track, Size::new(121.0, 28.0)),
    ];
    for other in others {
      assert!(volume_key_changed(Some(base), other));
    }
  }
}
