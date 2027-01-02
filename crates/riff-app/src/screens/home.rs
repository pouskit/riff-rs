//! Home `#view-discover` of Riff 44.1.1, "spotify" layout, the default of a
//! fresh Riff: "For you", "Home" and "Trending now", then the favorite artists.
//! The dimensions are in
//! pixels CSS convertis par [`tokens::css`] ; voir [`tokens::home`].
//!
//! The text fade (`.sp-fade`) and the row edges (`updateRowFade`) are a CSS mask in
//! Riff: here, a gradient of the page color placed over it.

use super::chrome::{tip, tips};
use super::common::list_context;
use super::right_panel::ellipsize;
use super::settings_system::{can_start_install, install_line};
use super::window_frame::overlay;
use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::daily_mixes::{mix_covers, without_lyrics};
use crate::i18n::I18n;
use crate::images::{ImageKey, SIZE_ROW};
use crate::now_row::{MIN_SONGS, NowMessage};
use crate::prefs::{BoolKey, DAILY_MIXES, FOR_YOU, NOW_SECTION, SettingsMessage, TRENDING};
use crate::song_mixes::{FROM_ACCOUNT, FROM_LIBRARY, NOTHING_YET, columns};
use crate::system::update_install;
use crate::theme::tokens::{home as metrics, shell};
use crate::theme::{fonts, icons, tokens};
use crate::ui::{HomeRow, ListId, ListRef, PlayerMessage, UiMessage};
use crate::ui_ids::{named, named_key};
use crate::update::mix_summary;
use crate::user_data::{DailyMix, SOURCE_TASTE, SavedAlbum, SongMixes, Track};
use crate::visuals::state::bezier_ease;
use crate::widgets::button::{glass_at, outline};
use crate::widgets::focus::focusable;
use crate::widgets::paged_row::{Cards, Page, paged_row};
use crate::widgets::wheel::horizontal_wheel;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::canvas::{self, Frame, Geometry, LineCap, Path, Stroke};
use iced::widget::scrollable::{self, Direction, Scrollbar};
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{
  Column, Row, button, canvas as canvas_widget, column, container, image, mouse_area, opaque,
  responsive, row, scrollable as scrollable_widget, sensor, space, stack, text,
};
use iced::{
  Background, Color, ContentFit, Element, Fill, Gradient, Length, Padding, Point, Radians,
  Rectangle, Renderer, Shadow, Size, Theme, Vector, border, gradient, mouse,
};
use material_colors::color::Rgb;
use std::collections::HashSet;
use std::time::Duration;

/// Cards of "Trending now": a chart may hold a hundred songs, the Explore page shows them all.
const TRENDING_CARDS: usize = 24;
/// Quick access tiles other than "Liked songs".
const QUICK_TILES: usize = 5;
/// Song grids ("For you", charts): songs per column, column width, row height, row spacing and thumbnail side.
pub(super) const SONG_ROWS: usize = 4;
pub(super) const SONG_COLUMN: f32 = 320.0;
const SONG_HEIGHT: f32 = tokens::css(56.0);
pub(super) const SONG_SPACING: f32 = tokens::css(4.0);
/// From one song of a column to the next.
pub(super) const SONG_PITCH: f32 = SONG_HEIGHT + SONG_SPACING;
const SONG_COVER: f32 = tokens::css(44.0);
const SONG_RANK: f32 = tokens::css(24.0);

const FADED: f32 = 0.4;
/// Time a column of "Right now" stays on the screen to count as shown.
const SEEN_AFTER: Duration = Duration::from_secs(2);
/// Columns of the row of the moment while its first answer is on its way: it holds 24 songs.
const WAITING_COLUMNS: usize = 6;

/// Riff color roles used by the home (`--md-sys-color-*`).
#[derive(Clone, Copy)]
pub(super) struct Roles {
  pub(super) on_surface: Color,
  pub(super) variant: Color,
  pub(super) outline: Color,
  pub(super) container: Color,
  pub(super) high: Color,
  pub(super) highest: Color,
  pub(super) primary: Color,
  pub(super) on_primary: Color,
  pub(super) primary_container: Color,
  pub(super) on_primary_container: Color,
  /// `--page-solid`: page background, under the rows.
  pub(super) page: Color,
  /// [`App::glass_buttons`].
  pub(super) glass: bool,
}

fn rgb(color: Rgb) -> Color {
  Color::from_rgb8(color.red, color.green, color.blue)
}

impl Roles {
  /// Text colors of a track that cannot be played for now.
  pub(super) fn faded(self) -> Self {
    Self {
      on_surface: self.on_surface.scale_alpha(FADED),
      variant: self.variant.scale_alpha(FADED),
      outline: self.outline.scale_alpha(FADED),
      primary: self.primary.scale_alpha(FADED),
      ..self
    }
  }

  pub(super) fn of(app: &App) -> Self {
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
      primary_container: rgb(s.primary_container),
      on_primary_container: rgb(s.on_primary_container),
      page: rgb(s.surface_dim),
      glass: app.glass_buttons(),
    }
  }

  /// `style` of a secondary button, in glass when the option asks for it.
  pub(super) fn secondary(self, style: button::Style, status: button::Status) -> button::Style {
    if self.glass {
      glass_at(style, self.on_surface, status)
    } else {
      style
    }
  }
}

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

/// `color` placed at `alpha` over `below`.
pub(super) fn blend(color: Color, below: Color, alpha: f32) -> Color {
  Color::from_rgb(
    color.r * alpha + below.r * (1.0 - alpha),
    color.g * alpha + below.g * (1.0 - alpha),
    color.b * alpha + below.b * (1.0 - alpha),
  )
}

/// First distinct covers of these tracks, completed with duplicates: `getMix4Covers`.
pub(crate) fn grid_covers(tracks: &[Track]) -> Vec<String> {
  let thumbs = || tracks.iter().filter_map(Track::thumb_url);
  let mut seen = HashSet::new();
  let mut covers: Vec<String> = thumbs()
    .filter(|url| seen.insert(url.clone()))
    .take(4)
    .collect();
  if covers.len() < 4 {
    covers.extend(thumbs().take(4 - covers.len()));
  }
  covers
}

/// Cover of a mix card: mosaic from four images (`spCard`, `gridCovers`).
fn mix_card_cover(mix: &DailyMix) -> Cover {
  let mut covers = mix_covers(mix);
  if covers.len() >= 4 {
    Cover::Grid(covers)
  } else {
    Cover::Url((!covers.is_empty()).then(|| covers.swap_remove(0)))
  }
}

/// Songs of "For you", when they are shown.
fn shown_songs(app: &App) -> &[Track] {
  // Without network, the row is shown only if all of it plays.
  if app.ui.home.offline && !app.row_plays_offline() {
    return &[];
  }
  app.song_tracks()
}

/// Places of a row of cards `pitch` apart, scrolled to `offset` in `width`, that show, with one more on each side.
pub(super) fn cards_near(offset: f32, width: f32, pitch: f32) -> std::ops::Range<usize> {
  let first = (offset.max(0.0) / pitch).floor() as usize;
  let last = ((offset.max(0.0) + width) / pitch).ceil() as usize;
  first.saturating_sub(1)..last + 1
}

/// The `count` cards of `row_id` whose covers are asked for: those on screen, none while the page hides the row.
fn cards_on_screen(app: &App, row_id: HomeRow, count: usize, width: f32) -> std::ops::Range<usize> {
  let home = &app.ui.home;
  let Some(slot) = row_id.index().filter(|&slot| home.on_screen[slot]) else {
    return 0..0;
  };
  let page =
    app.window.size.unwrap_or(DEFAULT_WINDOW).width - super::window_frame::sidebar_width(app);
  let near = cards_near(home.scroll[slot], page, width + metrics::CARD_GAP);
  near.start.min(count)..near.end.min(count)
}

/// Covers of the "For you" and "Right now" thumbnails, shown small: decoded at row size, not card size.
pub fn song_cover_urls(app: &App, out: &mut Vec<String>) {
  let mut ask = |row_id, songs: &[Track], columns: &[std::ops::Range<usize>]| {
    let near = cards_on_screen(app, row_id, columns.len(), SONG_COLUMN);
    let songs = columns[near]
      .iter()
      .filter_map(|column| songs.get(column.clone()));
    out.extend(
      songs
        .flatten()
        .filter_map(|track| tile_cover(app, row_id, track)),
    );
  };
  if app.home_section_shown(FOR_YOU) {
    let songs = shown_songs(app);
    let because = app.data.song_mixes.as_ref().map(|mixes| &mixes.because);
    let columns = because.map_or_else(Vec::new, |because| columns(songs, because));
    let columns: Vec<_> = columns.into_iter().map(|(range, _)| range).collect();
    ask(HomeRow::Songs, songs, &columns);
  }
  if app.home_section_shown(NOW_SECTION) {
    let list = &app.ui.home.now.list;
    let columns: Vec<_> = list
      .columns
      .iter()
      .map(|column| column.range.clone())
      .collect();
    ask(HomeRow::Now, &list.tracks, &columns);
  }
}

/// Pochettes de l'accueil.
pub fn cover_urls(app: &App, out: &mut Vec<String>, tiles: &mut Vec<String>) {
  let home = &app.ui.home;
  if app.starter_card_shown() {
    let found = home.starter.results.iter().map(|hit| &hit.avatar);
    let picked = app.starter_picked().iter().map(|artist| &artist.avatar);
    out.extend(found.chain(picked).flatten().cloned());
  }
  let daily = app.home_section_shown(DAILY_MIXES);
  if let Some(mixes) = app.data.daily_mixes.as_ref().filter(|_| daily) {
    let near = cards_on_screen(app, HomeRow::Made, mixes.mixes.len(), metrics::CARD_WIDTH);
    for mix in &mixes.mixes[near] {
      match mix_card_cover(mix) {
        Cover::Grid(urls) => tiles.extend(urls),
        Cover::Url(_) => out.extend(mix_covers(mix)),
      }
    }
  }
  tiles.extend(app.data.liked_custom_cover().map(str::to_string));
  tiles.extend(
    app
      .recent_tracks()
      .iter()
      .filter_map(|track| track.thumb_url()),
  );
  tiles.extend(
    app
      .data
      .playlists
      .iter()
      .take(QUICK_TILES)
      .filter_map(super::common::playlist_cover_url),
  );
  if app.home_section_shown(TRENDING) {
    out.extend(
      home
        .trending
        .iter()
        .take(TRENDING_CARDS)
        .filter_map(Track::thumb_url),
    );
  }
  out.extend(
    app
      .data
      .followed_artists()
      .iter()
      .filter_map(|artist| artist.avatar.clone()),
  );
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let mut page = Column::new()
    .spacing(metrics::SECTION_GAP)
    .width(Fill)
    .padding(Padding {
      top: metrics::HOME_SIDE,
      right: metrics::HOME_SIDE,
      bottom: metrics::HOME_BOTTOM,
      left: metrics::HOME_SIDE,
    });
  if let Some(card) = super::starter::card(app) {
    page = page.push(container(card).padding(Padding::ZERO.bottom(metrics::PROMO_MARGIN)));
  }
  if let Some(promo) = spotify_promo(app) {
    page = page.push(container(promo).padding(Padding::ZERO.bottom(metrics::PROMO_MARGIN)));
  }
  let mut releases = releases_section(app, roles);
  for section in app.home_sections() {
    let element = match section {
      "sp-now-sec" => now_section(app, roles),
      "sp-made-sec" => for_you_section(app, roles),
      "sp-songs-sec" => daily_section(app, roles),
      "sp-quick-sec" => Some(quick_section(app, roles)),
      "sp-trend-sec" => trending_section(app, roles),
      _ => {
        page = page.extend(releases.take());
        artists_section(app, roles)
      }
    };
    page = page.extend(element);
  }
  page = page.extend(releases);
  // `.main-content` scrolls with its padding; transparent thumb as long as the mouse is not on it.
  let content = container(page).padding(Padding {
    top: metrics::MAIN_TOP,
    right: metrics::MAIN_RIGHT,
    bottom: metrics::MAIN_BOTTOM,
    left: metrics::MAIN_LEFT,
  });
  let page = scrollable_widget(content)
    .direction(Direction::Vertical(
      Scrollbar::new()
        .width(metrics::SCROLLBAR)
        .scroller_width(metrics::SCROLLBAR)
        .margin(0),
    ))
    .style(move |_, status| page_scroll_style(roles, status))
    .width(Fill)
    .height(Fill);
  // Over the page, not in it: the reply comes seconds after the home, and nothing may move under a click. Always
  // the same two layers, so that the page keeps its scroll when the notice comes and goes.
  let notice = update_notice(app).unwrap_or_else(|| space().into());
  stack![page, notice].width(Fill).height(Fill).into()
}

/// Card of a newer version, centered at the top, where the header of the first section is empty.
#[must_use]
pub fn update_notice(app: &App) -> Option<Element<'_, Message>> {
  let release = app.update_notice()?;
  let roles = Roles::of(app);
  let mut texts = column![
    text(format!(
      "{} {}",
      app.i18n.t("Version available:"),
      release.version
    ))
    .size(metrics::PROMO_SUB)
    .font(fonts::BOLD)
  ]
  .spacing(metrics::PROMO_TEXT_GAP)
  .width(Fill);
  if let Some(status) = install_line(app) {
    texts = texts.push(text(status).size(metrics::PROMO_SUB).color(roles.variant));
  }
  let action = if !update_install::can_install() {
    Some(("Open release page", Message::OpenReleasePage))
  } else {
    can_start_install(app).then_some(("Install", Message::UpdateInstall))
  };
  let mut content = row![texts]
    .spacing(metrics::PROMO_GAP)
    .align_y(Vertical::Center);
  if let Some((label, message)) = action {
    let pill = button(
      text(app.i18n.t(label))
        .size(metrics::PROMO_BUTTON_TEXT)
        .font(fonts::MEDIUM),
    )
    .padding(Padding::from([
      metrics::NOTICE_BUTTON_PADDING_Y,
      metrics::PROMO_BUTTON_PADDING_X,
    ]))
    .style(primary_pill_style(roles))
    .on_press(message.clone());
    content = content.push(
      focusable(pill)
        .ripple(label, roles.on_primary, tokens::css(18.0))
        .on_activate(Some(message))
        .radius(tokens::css(18.0)),
    );
  }
  let close = icon_pill(
    roles,
    icons::CLOSE,
    metrics::PROMO_CLOSE_ICON,
    metrics::PROMO_CLOSE,
    Message::UpdateNoticeClose,
  );
  let content = content.push(tip(named("update-close", close), app.i18n.t(tips::CLOSE)));
  // Opaque even over a backdrop: the page scrolls under it.
  let card = container(content)
    .padding(Padding::from([
      metrics::NOTICE_PADDING_Y,
      metrics::PROMO_PADDING_X,
    ]))
    .width(Fill)
    .style(move |_| {
      container::Style::default()
        .background(roles.highest)
        .color(roles.on_surface)
        .border(border::rounded(metrics::PROMO_RADIUS))
    });
  // The width is bounded outside the card: the clicks beside it stay with the page.
  let bounded = container(opaque(named("update-notice", card))).max_width(metrics::NOTICE_WIDTH);
  Some(
    container(bounded)
      .center_x(Fill)
      .padding(Padding {
        top: shell::FADE_TOP,
        left: metrics::MAIN_LEFT,
        right: metrics::MAIN_RIGHT,
        bottom: 0.0,
      })
      .into(),
  )
}

pub(super) fn page_scroll_style(roles: Roles, status: scrollable::Status) -> scrollable::Style {
  let shown = matches!(
    status,
    scrollable::Status::Hovered {
      is_vertical_scrollbar_hovered: true,
      ..
    } | scrollable::Status::Dragged {
      is_vertical_scrollbar_dragged: true,
      ..
    }
  );
  let color = if shown {
    Color {
      a: metrics::SCROLLER_SHARE,
      ..roles.on_surface
    }
  } else {
    Color::TRANSPARENT
  };
  let rail = scrollable::Rail {
    background: None,
    border: border::rounded(9999),
    scroller: scrollable::Scroller {
      background: Background::Color(color),
      border: border::rounded(9999),
    },
  };
  scrollable::Style {
    container: container::Style::default(),
    vertical_rail: rail,
    horizontal_rail: rail,
    gap: None,
    auto_scroll: scrollable::default(&Theme::Dark, status).auto_scroll,
  }
}

/// Horizontal gradient of a `color` band: opaque on the right (`opaque_right`) or on the left. The iced angle is read
/// as in CSS: `FRAC_PI_2` goes from left to right (`iced_core-0.14.0/src/angle.rs:87`), `0` would go from bottom to top.
pub(super) fn fade_strip(
  color: Color,
  opaque_right: bool,
  width: f32,
) -> Element<'static, Message> {
  let clear = Color { a: 0.0, ..color };
  let linear = gradient::Linear::new(Radians(std::f32::consts::FRAC_PI_2));
  let linear = if opaque_right {
    linear.add_stop(0.0, clear).add_stop(1.0, color)
  } else {
    linear.add_stop(0.0, color).add_stop(1.0, clear)
  };
  container(space())
    .width(width)
    .height(Fill)
    .style(move |_| container::Style::default().background(Gradient::Linear(linear)))
    .into()
}

/// Text on one clipped line, with the `.sp-fade` fade on its last 28 px.
fn faded<'a>(
  content: Element<'a, Message>,
  height: f32,
  background: Option<Color>,
) -> Element<'a, Message> {
  let clipped = container(content).width(Fill).height(height).clip(true);
  match background {
    None => clipped.into(),
    Some(color) => stack![
      clipped,
      container(fade_strip(color, true, metrics::TEXT_FADE))
        .width(Fill)
        .height(Fill)
        .align_x(Horizontal::Right),
    ]
    .width(Fill)
    .height(height)
    .into(),
  }
}

pub(super) fn line<'a>(
  label: String,
  size: f32,
  font: iced::Font,
  color: Color,
) -> Element<'a, Message> {
  text(label)
    .size(size)
    .font(font)
    .color(color)
    .line_height(LineHeight::Relative(metrics::TEXT_LINE))
    .wrapping(Wrapping::None)
    .into()
}

/// Text fade: absent when a custom background replaces the page.
pub(super) fn text_fade(app: &App, roles: Roles) -> Option<Color> {
  (!app.has_backdrop()).then_some(roles.page)
}

/// Content of a card's cover.
enum Cover {
  /// Image seule, ou pochette vide (`showCoverPlaceholder`).
  Url(Option<String>),
  /// 2 x 2 mosaic (`.sp-grid-cover`).
  Grid(Vec<String>),
}

pub(super) fn loaded<'a>(
  app: &App,
  url: &str,
  width: f32,
  height: f32,
  radius: border::Radius,
) -> Option<Element<'a, Message>> {
  let handle = app.images.card(url, width.max(height))?;
  Some(
    image(handle.clone())
      .width(width)
      .height(height)
      .content_fit(ContentFit::Cover)
      .border_radius(radius)
      .into(),
  )
}

/// Flat box of `background`, centered content.
pub(super) fn flat<'a>(
  width: f32,
  height: f32,
  background: Color,
  radius: border::Radius,
  content: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
  container(content.unwrap_or_else(|| space().into()))
    .width(width)
    .height(height)
    .align_x(Horizontal::Center)
    .align_y(Vertical::Center)
    .style(move |_| {
      container::Style::default()
        .background(background)
        .border(border::Border {
          radius,
          ..border::Border::default()
        })
    })
    .into()
}

/// Icon without image, at `share` of the side and 60 % opacity (`.sp-card-cover-empty svg`).
fn empty_icon<'a>(css_px: f32, roles: Roles) -> Element<'a, Message> {
  container(icons::glyph_px(icons::SP_COVER_EMPTY, css_px))
    .style(move |_| {
      container::Style::default().color(Color {
        a: metrics::EMPTY_ICON_OPACITY,
        ..roles.variant
      })
    })
    .into()
}

/// `.m3-circular-progress`: ring turning in 1.4 s, head arc that stretches then shrinks back
/// (`m3Rotate`, `m3Dash`). `elapsed` comes from the `App` clock (`SpinnerClock`): the view stays pure.
struct Spinner {
  track: Color,
  head: Color,
  elapsed: Duration,
}

impl Spinner {
  const RADIUS: f32 = 18.0;
  const WIDTH: f32 = 4.0;
  const VIEW_BOX: f32 = 48.0;

  /// Progress (0 to 1) in the 1.4 s period, shared by `m3Rotate` and `m3Dash`.
  fn progress(elapsed: Duration) -> f32 {
    let period = metrics::SPINNER_PERIOD_SECS;
    (elapsed.as_secs_f32() % period) / period
  }

  /// `(dasharray, dashoffset, rotation in radians)` at `elapsed`. Under reduction (`reduced`), `m3Rotate` and `m3Dash` (not `!important`)
  /// end immediately and the spinner returns to its rest shape: arc of 80 units from 3 o'clock, no rotation.
  fn pose(elapsed: Duration, reduced: bool) -> (f32, f32, f32) {
    if reduced {
      return (metrics::SPINNER_BASE_DASH, 0.0, 0.0);
    }
    let t = Self::progress(elapsed);
    let (dash, offset) = Self::dash(t);
    (dash, offset, std::f32::consts::TAU * t)
  }

  /// `(stroke-dasharray, stroke-dashoffset)` of `m3Dash` at `t` (0 to 1): `ease-in-out` applies to each of the two
  /// intervals `0 % -> 50 %` and `50 % -> 100 %`, as for a `@keyframes` rule.
  fn dash(t: f32) -> (f32, f32) {
    if t < 0.5 {
      let e = bezier_ease(metrics::SPINNER_DASH_CURVE, t * 2.0);
      (
        metrics::SPINNER_DASH_START + (metrics::SPINNER_DASH_END - metrics::SPINNER_DASH_START) * e,
        metrics::SPINNER_OFFSET_MID * e,
      )
    } else {
      let e = bezier_ease(metrics::SPINNER_DASH_CURVE, (t - 0.5) * 2.0);
      (
        metrics::SPINNER_DASH_END,
        metrics::SPINNER_OFFSET_MID
          + (metrics::SPINNER_OFFSET_END - metrics::SPINNER_OFFSET_MID) * e,
      )
    }
  }
}

impl canvas::Program<Message> for Spinner {
  type State = ();

  fn draw(
    &self,
    (): &(),
    renderer: &Renderer,
    _theme: &Theme,
    bounds: Rectangle,
    _cursor: mouse::Cursor,
  ) -> Vec<Geometry> {
    let scale = bounds.width / Self::VIEW_BOX;
    let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
    let radius = Self::RADIUS * scale;
    let width = Self::WIDTH * scale;
    let mut frame = Frame::new(renderer, bounds.size());
    frame.stroke(
      &Path::circle(center, radius),
      Stroke::default().with_color(self.track).with_width(width),
    );
    let circumference = std::f32::consts::TAU * Self::RADIUS;
    let (dash, offset, spin) = Self::pose(self.elapsed, crate::motion::Gate::REDUCED.instant());
    let (from, to) = (-offset, (-offset + dash).min(circumference));
    if from < circumference && to > from {
      let arc = Path::new(|path| {
        path.arc(canvas::path::Arc {
          center,
          radius,
          start_angle: Radians(from / Self::RADIUS + spin),
          end_angle: Radians(to / Self::RADIUS + spin),
        });
      });
      frame.stroke(
        &arc,
        Stroke::default()
          .with_color(self.head)
          .with_width(width)
          .with_line_cap(LineCap::Round),
      );
    }
    vec![frame.into_geometry()]
  }
}

fn spinner<'a>(side: f32, roles: Roles, elapsed: Duration) -> Element<'a, Message> {
  canvas_widget(Spinner {
    track: roles.highest,
    head: roles.primary,
    elapsed,
  })
  .width(side)
  .height(side)
  .into()
}

/// `.g-spinner`, at elapsed time `elapsed` of the `App` clock (see `widgets::spinner`).
pub(super) fn g_spinner<'a>(side: f32, roles: Roles, elapsed: Duration) -> Element<'a, Message> {
  crate::widgets::spinner::g_spinner(side, roles.primary, elapsed)
}

/// Square cover of a card (`.sp-card-cover`): image, mosaic or waiting on `surface-container-high`.
fn card_cover<'a>(app: &App, roles: Roles, cover: &Cover) -> Element<'a, Message> {
  let side = metrics::CARD_WIDTH;
  let radius = border::Radius::from(metrics::COVER_RADIUS);
  match cover {
    Cover::Url(Some(url)) => loaded(app, url, side, side, radius)
      .unwrap_or_else(|| flat(side, side, roles.high, radius, None)),
    Cover::Url(None) => flat(
      side,
      side,
      roles.high,
      radius,
      Some(empty_icon(
        metrics::EMPTY_ICON_SHARE * metrics::CARD_WIDTH / tokens::ZOOM,
        roles,
      )),
    ),
    Cover::Grid(urls) => {
      let cell = (side - 3.0 * metrics::GRID_GAP) / 2.0;
      let small = border::Radius::from(metrics::GRID_RADIUS);
      let at = |index: usize| -> Element<'a, Message> {
        urls
          .get(index)
          .and_then(|url| loaded(app, url, cell, cell, small))
          .unwrap_or_else(|| space().width(cell).height(cell).into())
      };
      container(
        column![
          row![at(0), at(1)].spacing(metrics::GRID_GAP),
          row![at(2), at(3)].spacing(metrics::GRID_GAP),
        ]
        .spacing(metrics::GRID_GAP),
      )
      .padding(metrics::GRID_GAP)
      .width(side)
      .height(side)
      .style(move |_| {
        container::Style::default()
          .background(roles.high)
          .border(border::rounded(radius))
      })
      .into()
    }
  }
}

/// Card of a row (`.sp-card`): cover, title and subtitle.
struct Card {
  row: HomeRow,
  index: usize,
  cover: Cover,
  title: String,
  sub: String,
  explicit: bool,
  /// Without message, the card is a wait (`Daily Mix n` during generation).
  message: Option<Message>,
  /// "Play" button placed on the cover, shown on hover only.
  play: Option<Message>,
  menu: Option<CardMenu>,
}

/// Context menu of a card or a tile.
enum CardMenu {
  List(ListRef),
  /// One row of a list: the menu of the track.
  Row(ListId, usize),
}

impl CardMenu {
  fn on_context(self) -> Box<dyn Fn(Point) -> Message> {
    match self {
      Self::List(list) => Box::new(list_context(list)),
      Self::Row(list, index) => {
        Box::new(move |position| ui(UiMessage::RowMenu(list, index, position)))
      }
    }
  }
}

/// `.explicit-badge`: 14 px square, 9 px "E".
pub(super) fn explicit_badge<'a>(roles: Roles) -> Element<'a, Message> {
  let side = tokens::css(14.0);
  container(
    text("E")
      .size(tokens::css(9.0))
      .font(fonts::BOLD)
      .color(Color::from_rgb8(0x12, 0x12, 0x12)),
  )
  .width(side)
  .height(side)
  .align_x(Horizontal::Center)
  .align_y(Vertical::Center)
  .style(move |_| {
    container::Style::default()
      .background(roles.variant)
      .border(border::rounded(tokens::css(3.0)))
  })
  .into()
}

fn card<'a>(app: &App, roles: Roles, spec: Card) -> Element<'a, Message> {
  let key = (spec.row, spec.index);
  let hovered = app.ui.home.hover == Some(key);
  let fade = text_fade(app, roles);
  let title_height = tokens::text::CARD_TITLE * metrics::TEXT_LINE;
  let sub_height = tokens::text::SUBTITLE * metrics::TEXT_LINE;
  // `.sp-card:hover .sp-card-cover`: `translateY(-2px)` in `transition: transform 180ms ease`. The lift
  // of 2 px is reserved for rest; without track (state set without message), the value follows `hover`.
  let raised = app
    .ui
    .home
    .lift
    .value(key, app.now, f32::from(u8::from(hovered)));
  let lift = metrics::COVER_LIFT * (1.0 - raised);
  let cover = card_cover(app, roles, &spec.cover);
  // Button only under the pointer: without animation, nothing is added to the card images at rest. Only the cover
  // changes shape, it has no state; the card, its button and its hover area keep theirs.
  let cover = match spec.play.filter(|_| hovered) {
    Some(play) => stack![
      cover,
      container(play_button(app, roles, play))
        .padding(metrics::CARD_PLAY_MARGIN)
        .align_right(Fill)
        .align_bottom(Fill)
    ]
    .into(),
    None => cover,
  };
  let mut body = column![
    space().height(lift),
    cover,
    space().height(metrics::TITLE_MARGIN + metrics::COVER_LIFT - lift),
    faded(
      line(
        spec.title,
        tokens::text::CARD_TITLE,
        fonts::SEMIBOLD,
        roles.on_surface
      ),
      title_height,
      fade
    ),
    space().height(metrics::SUB_MARGIN),
  ]
  .width(metrics::CARD_WIDTH);
  let sub = line(spec.sub, tokens::text::SUBTITLE, fonts::UI, roles.variant);
  let sub = if spec.explicit {
    row![explicit_badge(roles), space().width(tokens::css(6.0)), sub]
      .align_y(Vertical::Center)
      .into()
  } else {
    sub
  };
  body = body.push(faded(sub, sub_height, fade));
  let Some(message) = spec.message else {
    return container(body).width(metrics::CARD_WIDTH).into();
  };
  let widget = button(body)
    .padding(0)
    .width(metrics::CARD_WIDTH)
    .style(|_, _| button::Style::default())
    .on_press(message.clone());
  let (row_id, index) = (spec.row, spec.index);
  let mut entry = focusable(widget)
    .on_activate(Some(message))
    .radius(metrics::COVER_RADIUS);
  if let Some(menu) = spec.menu {
    entry = entry.on_context(menu.on_context());
  }
  mouse_area(entry)
    .on_enter(ui(UiMessage::HomeHover(row_id, index, true)))
    .on_exit(ui(UiMessage::HomeHover(row_id, index, false)))
    .into()
}

/// Round "Play" button of a card: `primary`, `on-primary` layer at 8 % on hover and 12 % on press, no transition.
pub(super) fn play_button<'a>(app: &App, roles: Roles, message: Message) -> Element<'a, Message> {
  let side = metrics::CARD_PLAY;
  let widget =
    button(container(icons::glyph_px(icons::PL_PLAY, metrics::CARD_PLAY_ICON)).center(Fill))
      .padding(0)
      .width(side)
      .height(side)
      .style(move |_, status| {
        let fill = match status {
          button::Status::Hovered => overlay(roles.primary, roles.on_primary, 0.08),
          button::Status::Pressed => overlay(roles.primary, roles.on_primary, 0.12),
          _ => roles.primary,
        };
        button::Style {
          background: Some(Background::Color(fill)),
          text_color: roles.on_primary,
          border: border::rounded(side / 2.0),
          ..button::Style::default()
        }
      })
      .on_press(message);
  tip(named("card-play", widget), app.i18n.t("Play"))
}

/// Columns of a row: card width, gap, row height and height of the arrows.
#[derive(Clone, Copy)]
struct RowSize {
  item_width: f32,
  gap: f32,
  height: f32,
  middle: f32,
}

impl RowSize {
  const CARDS: Self = Self {
    item_width: metrics::CARD_WIDTH,
    gap: metrics::CARD_GAP,
    height: metrics::CARD_HEIGHT,
    middle: metrics::COVER_LIFT + metrics::CARD_WIDTH / 2.0,
  };
}

/// Arrow of a row: round, over the cards, readable on any cover.
fn row_arrow<'a>(roles: Roles, key: &str, page: Page) -> Element<'a, Page> {
  let (glyph, prefix) = match page {
    Page::Back => (icons::ROW_BACK, "row-back"),
    Page::Forward => (icons::ROW_FORWARD, "row-forward"),
  };
  let widget = button(container(icons::glyph_px(glyph, metrics::ARROW_ICON)).center(Fill))
    .padding(0)
    .width(metrics::ARROW)
    .height(metrics::ARROW)
    .style(move |theme, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      let (fill, label) = if hovered {
        (roles.primary, roles.on_primary)
      } else {
        (roles.highest, roles.on_surface)
      };
      button::Style {
        background: Some(Background::Color(fill)),
        text_color: label,
        border: outline(theme, status, tokens::radius::FULL),
        shadow: Shadow {
          color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
          offset: Vector::new(0.0, 2.0),
          blur_radius: 8.0,
        },
        ..button::Style::default()
      }
    })
    .on_press(page);
  let arrow = focusable(widget)
    .on_activate(Some(page))
    .radius(metrics::ARROW / 2.0);
  named_key(prefix, &key, arrow)
}

/// The one row of cards of the app that scrolls sideways: `cards` in a hidden bar, faded at the cut edges, with an arrow
/// on each side that has more. The vertical wheel is left to the page. `key` names its arrows and, with `id`, its place.
pub(super) fn paged_cards<'a>(
  app: &App,
  roles: Roles,
  (key, id): (&str, Option<&'static str>),
  cards: impl Into<Element<'a, Message>>,
  (height, spec): (f32, Cards),
  on_scroll: impl Fn(f32) -> Message + 'a,
) -> Element<'a, Message> {
  let mut scroller = scrollable_widget(cards)
    .direction(Direction::Horizontal(
      Scrollbar::new().width(0).scroller_width(0).margin(0),
    ))
    .style(move |_, status| page_scroll_style(roles, status))
    .on_scroll(move |viewport| on_scroll(viewport.absolute_offset().x))
    .width(Fill)
    .height(height);
  if let Some(id) = id {
    scroller = scroller.id(id);
  }
  let arrows = [Page::Back, Page::Forward].map(|page| row_arrow(roles, key, page));
  let fade = text_fade(app, roles).map(|page| (page, metrics::ROW_FADE));
  paged_row(horizontal_wheel(scroller), arrows, spec, fade).into()
}

/// Row of cards of the home (`.sp-row`), all of them built.
fn card_row<'a>(
  app: &'a App,
  roles: Roles,
  row_id: HomeRow,
  count: usize,
  build: impl Fn(usize) -> Element<'a, Message> + 'a,
  size: RowSize,
) -> Element<'a, Message> {
  let cards = Row::with_children((0..count).map(build)).spacing(size.gap);
  let row = paged_cards(
    app,
    roles,
    (row_id.scroll_id(), Some(row_id.scroll_id())),
    cards,
    (
      size.height,
      Cards {
        pitch: size.item_width + size.gap,
        gap: size.gap,
        middle: size.middle,
        inset: metrics::ARROW_INSET,
      },
    ),
    move |offset| ui(UiMessage::HomeRowScrolled(row_id, offset)),
  );
  if !matches!(row_id, HomeRow::Now | HomeRow::Songs | HomeRow::Made) {
    return row;
  }
  // Its covers are asked for once the page shows it.
  sensor(row)
    .key(row_id)
    .on_show(move |_| ui(UiMessage::HomeRowSeen(row_id, true)))
    .on_hide(ui(UiMessage::HomeRowSeen(row_id, false)))
    .into()
}

/// Round `.btn-icon-pill` button: `surface-container`, then `surface-container-highest` and layer
/// `--hl` at 8 % on hover, 12 % on press, radius at 40 % on hover.
fn pill_style(roles: Roles, side: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
  move |theme, status| {
    let (fill, label, radius) = match status {
      button::Status::Hovered => (
        overlay(roles.highest, roles.on_surface, 0.08),
        roles.on_surface,
        side * 0.4,
      ),
      button::Status::Pressed => (
        overlay(roles.highest, roles.on_surface, 0.12),
        roles.on_surface,
        tokens::css(12.0),
      ),
      _ => (roles.container, roles.variant, side / 2.0),
    };
    let style = button::Style {
      background: Some(Background::Color(fill)),
      text_color: label,
      border: outline(theme, status, radius),
      ..button::Style::default()
    };
    roles.secondary(style, status)
  }
}

pub(super) fn icon_pill<'a>(
  roles: Roles,
  glyph: &'a str,
  css_px: f32,
  side: f32,
  message: Message,
) -> Element<'a, Message> {
  let widget = button(container(icons::glyph_px(glyph, css_px)).center(Fill))
    .padding(0)
    .width(side)
    .height(side)
    .style(pill_style(roles, side))
    .on_press(message.clone());
  focusable(widget)
    .ripple(glyph, roles.variant, side / 2.0)
    .on_activate(Some(message))
    .radius(side / 2.0)
    .into()
}

/// Two-state `icon_pill`: active, solid `primary` like the toggle buttons of the playbar.
pub(super) fn icon_toggle_pill<'a>(
  roles: Roles,
  glyph: &'a str,
  css_px: f32,
  side: f32,
  active: bool,
  message: Message,
) -> Element<'a, Message> {
  if !active {
    return icon_pill(roles, glyph, css_px, side, message);
  }
  let style = move |theme: &Theme, status: button::Status| {
    let share = match status {
      button::Status::Hovered => 0.08,
      button::Status::Pressed => 0.12,
      _ => 0.0,
    };
    button::Style {
      background: Some(Background::Color(overlay(
        roles.primary,
        roles.on_surface,
        share,
      ))),
      text_color: roles.on_primary,
      border: outline(theme, status, side / 2.0),
      ..button::Style::default()
    }
  };
  let widget = button(container(icons::glyph_px(glyph, css_px)).center(Fill))
    .padding(0)
    .width(side)
    .height(side)
    .style(style)
    .on_press(message.clone());
  focusable(widget)
    .ripple(glyph, roles.on_primary, side / 2.0)
    .on_activate(Some(message))
    .radius(side / 2.0)
    .into()
}

/// `icon_pill` of a track row: Riff puts the ripple on `.track-row` (`closest(RIPPLE_SEL)`), not on the button.
pub(super) fn row_icon_pill<'a>(
  roles: Roles,
  glyph: &'a str,
  css_px: f32,
  side: f32,
  message: Message,
) -> Element<'a, Message> {
  let widget = button(container(icons::glyph_px(glyph, css_px)).center(Fill))
    .padding(0)
    .width(side)
    .height(side)
    .style(pill_style(roles, side))
    .on_press(message.clone());
  focusable(widget)
    .on_activate(Some(message))
    .radius(side / 2.0)
    .into()
}

/// `.sp-section h2`: icon, text in weight 700 and, for "For you", the refresh button.
pub(super) fn section<'a>(
  roles: Roles,
  glyph: &'a str,
  label: String,
  action: Option<Element<'a, Message>>,
  body: Element<'a, Message>,
  card_row: bool,
) -> Element<'a, Message> {
  let mut header = row![
    icons::glyph_px(glyph, metrics::H2_ICON),
    text(label)
      .size(tokens::text::SECTION_TITLE)
      .font(fonts::BOLD)
      .color(roles.on_surface)
      .line_height(LineHeight::Relative(metrics::H2_LINE)),
  ]
  .spacing(metrics::H2_GAP)
  .align_y(Vertical::Center);
  if let Some(action) = action {
    header = header.push(space().width(Fill)).push(action);
  }
  // The 2 px lift reserved above the covers comes out of the title margin: nothing moves.
  let margin = if card_row {
    metrics::H2_MARGIN - metrics::COVER_LIFT
  } else {
    metrics::H2_MARGIN
  };
  column![
    container(header)
      .padding(Padding::ZERO.bottom(margin))
      .width(Fill),
    body
  ]
  .width(Fill)
  .into()
}

/// The spinner of "For you", waiting for its first songs, is on screen.
#[must_use]
pub fn for_you_spinner_shown(app: &App) -> bool {
  app.screen == super::Screen::Home
    && app.ui.home.songs_busy
    && app.ui.home.songs_asked.is_none()
    && !app.ui.home.offline
    && app.song_tracks().is_empty()
    && app.home_section_shown(FOR_YOU)
    && !app.starter_card_shown()
}

/// The spinner of the trending row is on screen (`renderTrending`).
#[must_use]
pub fn trending_spinner_shown(app: &App) -> bool {
  app.screen == super::Screen::Home
    && app.ui.home.trending.is_empty()
    && app.ui.home.trending_loading
}

fn for_you_section<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  // The card of a new listener stands for the empty section.
  if app.starter_card_shown() {
    return None;
  }
  let songs = shown_songs(app);
  if app.ui.home.offline && songs.is_empty() {
    return None;
  }
  let body = if !songs.is_empty() {
    for_you_grid(app, roles, songs)
  } else if app.ui.home.songs_asked.is_some() {
    // The engine answers at once: a spinner would only make the page jump.
    space()
      .height(tokens::text::SUBTITLE * metrics::TEXT_LINE)
      .into()
  } else if app.ui.home.songs_busy {
    big_spinner(roles, app.home_spinner.elapsed(app.now))
  } else {
    text(app.i18n.t(NOTHING_YET))
      .size(tokens::text::SUBTITLE)
      .line_height(LineHeight::Relative(metrics::TEXT_LINE))
      .color(roles.variant)
      .into()
  };
  let refresh = icon_pill(
    roles,
    icons::SP_REFRESH,
    metrics::REFRESH_ICON,
    metrics::REFRESH,
    ui(UiMessage::HomeRefresh),
  );
  let refresh = tip(named("home-refresh", refresh), app.i18n.t(tips::REFRESH));
  let discovery = icon_toggle_pill(
    roles,
    icons::SP_DISCOVER,
    metrics::REFRESH_ICON,
    metrics::REFRESH,
    app.data.discovery,
    Message::Settings(SettingsMessage::SetBool(
      BoolKey::Discovery,
      !app.data.discovery,
    )),
  );
  let discovery = tip(
    named("home-discovery", discovery),
    app.i18n.t(tips::DISCOVERY),
  );
  let actions = row![radio_button(app, roles), discovery, refresh]
    .spacing(metrics::H2_GAP)
    .align_y(Vertical::Center);
  Some(section(
    roles,
    icons::SECTION_FOR_YOU,
    app.i18n.t("For you"),
    Some(actions.into()),
    body,
    false,
  ))
}

fn daily_section<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  let mixes: &[DailyMix] = app
    .data
    .daily_mixes
    .as_ref()
    .map_or(&[], |mixes| mixes.mixes.as_slice());
  if mixes.is_empty() {
    return None;
  }
  let row_element = card_row(
    app,
    roles,
    HomeRow::Made,
    mixes.len(),
    move |index| {
      let Some(mix) = mixes.get(index) else {
        return space().into();
      };
      let summary = mix_summary(mix, index, &app.i18n);
      let mut sub = mix.artists.join(", ");
      if without_lyrics(mix) {
        let none = app.i18n.t("no lyrics");
        sub = if sub.is_empty() {
          none
        } else {
          format!("{sub} \u{b7} {none}")
        };
      }
      let spec = Card {
        row: HomeRow::Made,
        index,
        cover: mix_card_cover(mix),
        title: summary.title.clone().unwrap_or_default(),
        sub,
        explicit: false,
        message: Some(ui(UiMessage::OpenMix(index))),
        play: Some(ui(UiMessage::PlayMix(index))),
        menu: Some(CardMenu::List(ListRef::Album(Box::new(summary)))),
      };
      card(app, roles, spec)
    },
    RowSize::CARDS,
  );
  Some(section(
    roles,
    icons::MUSIC_NOTE,
    app.i18n.t("Daily Mixes"),
    None,
    row_element,
    true,
  ))
}

/// Content of a tile's cover (`.sp-tile-cover`).
enum TileCover {
  Heart,
  Url(Option<String>),
}

struct Tile {
  index: usize,
  cover: TileCover,
  title: String,
  sub: Option<String>,
  message: Message,
  menu: Option<CardMenu>,
}

fn tile<'a>(app: &App, roles: Roles, spec: Tile) -> Element<'a, Message> {
  let hovered = app.ui.home.hover == Some((HomeRow::Quick, spec.index));
  let side = metrics::TILE_HEIGHT;
  let left = border::Radius {
    top_left: metrics::TILE_RADIUS,
    top_right: 0.0,
    bottom_right: 0.0,
    bottom_left: metrics::TILE_RADIUS,
  };
  // iced_wgpu 0.14 turns the corners of an image half a turn (`select` order in `shader/image.wgsl`): the left ones
  // of the card are asked for on the right.
  let picture = border::Radius {
    top_left: 0.0,
    top_right: metrics::TILE_RADIUS,
    bottom_right: metrics::TILE_RADIUS,
    bottom_left: 0.0,
  };
  let cover: Element<'a, Message> = match &spec.cover {
    TileCover::Heart => flat(
      side,
      side,
      roles.primary_container,
      left,
      Some(
        container(icons::glyph_px(
          icons::LIKED_HEART,
          metrics::TILE_HEART_ICON,
        ))
        .style(move |_| container::Style::default().color(roles.on_primary_container))
        .into(),
      ),
    ),
    TileCover::Url(Some(url)) => loaded(app, url, side, side, picture)
      .unwrap_or_else(|| flat(side, side, roles.highest, left, None)),
    TileCover::Url(None) => flat(
      side,
      side,
      roles.highest,
      left,
      Some(empty_icon(metrics::TILE_EMPTY_ICON / tokens::ZOOM, roles)),
    ),
  };
  let resting = Color {
    a: metrics::TILE_ALPHA,
    ..roles.high
  };
  // Background under the text, for the fade: the page under `surface-container-high` at 70 %, or `highest`.
  let behind = if hovered {
    roles.highest
  } else {
    blend(roles.high, roles.page, metrics::TILE_ALPHA)
  };
  let fade = text_fade(app, roles).map(|_| behind);
  let title_height = tokens::text::CARD_TITLE * metrics::TEXT_LINE;
  let sub_height = tokens::text::SUBTITLE * metrics::TEXT_LINE;
  let mut lines = column![faded(
    line(
      spec.title,
      tokens::text::CARD_TITLE,
      fonts::SEMIBOLD,
      roles.on_surface
    ),
    title_height,
    fade
  )];
  if let Some(sub) = spec.sub {
    lines = lines.push(faded(
      line(sub, tokens::text::SUBTITLE, fonts::UI, roles.variant),
      sub_height,
      fade,
    ));
  }
  let body = row![
    cover,
    container(lines)
      .width(Fill)
      .align_y(Vertical::Center)
      .height(Fill),
  ]
  .spacing(metrics::TILE_GAP)
  .padding(Padding::ZERO.right(metrics::TILE_PADDING_RIGHT));
  let widget = button(body)
    .padding(0)
    .width(Fill)
    .height(side)
    .style(move |_, status| {
      let hot = hovered || matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: Some(Background::Color(if hot { roles.highest } else { resting })),
        text_color: roles.on_surface,
        border: border::rounded(metrics::TILE_RADIUS),
        ..button::Style::default()
      }
    })
    .on_press(spec.message.clone());
  let index = spec.index;
  let mut entry = focusable(widget)
    .on_activate(Some(spec.message))
    .radius(metrics::TILE_RADIUS);
  if let Some(menu) = spec.menu {
    entry = entry.on_context(menu.on_context());
  }
  mouse_area(entry)
    .on_enter(ui(UiMessage::HomeHover(HomeRow::Quick, index, true)))
    .on_exit(ui(UiMessage::HomeHover(HomeRow::Quick, index, false)))
    .into()
}

/// `renderQuickAccess`: "Liked songs", up to five recent tracks, then playlists to
/// complete these five tiles.
fn quick_tiles(app: &App) -> Vec<Tile> {
  let favorites = app.data.favorites.len();
  let mut tiles = vec![Tile {
    index: 0,
    cover: app
      .data
      .liked_custom_cover()
      .map_or(TileCover::Heart, |url| {
        TileCover::Url(Some(url.to_string()))
      }),
    title: app.liked_title(),
    sub: (favorites > 0).then(|| app.i18n.count(favorites, "1 song", "{count} songs")),
    message: Message::Navigate(crate::screens::Screen::Liked),
    menu: Some(CardMenu::List(ListRef::Liked)),
  }];
  let recent = app.recent_tracks();
  for (index, track) in recent.iter().enumerate() {
    tiles.push(Tile {
      index: tiles.len(),
      cover: TileCover::Url(track.thumb_url()),
      title: app.i18n.name(track.title_text()).to_string(),
      sub: Some(app.i18n.name(&track.artist_text()).to_string()),
      message: ui(UiMessage::RowActivated(ListId::Recent, index)),
      menu: Some(CardMenu::Row(ListId::Recent, index)),
    });
  }
  if recent.len() < QUICK_TILES {
    for playlist in app.data.playlists.iter().take(QUICK_TILES - recent.len()) {
      tiles.push(Tile {
        index: tiles.len(),
        cover: TileCover::Url(super::common::playlist_cover_url(playlist)),
        title: playlist
          .name
          .clone()
          .unwrap_or_else(|| app.i18n.t("Untitled")),
        sub: Some(
          app
            .i18n
            .count(playlist.tracks.len(), "1 track", "{count} tracks"),
        ),
        message: ui(UiMessage::OpenPlaylist(
          playlist.id.clone().unwrap_or_default(),
        )),
        menu: playlist
          .id
          .clone()
          .map(|id| CardMenu::List(ListRef::Playlist(id))),
      });
    }
  }
  tiles
}

fn quick_section<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  let mut tiles = quick_tiles(app)
    .into_iter()
    .map(|spec| tile(app, roles, spec))
    .collect::<Vec<_>>()
    .into_iter();
  let mut grid = Column::new().spacing(metrics::QUICK_GAP).width(Fill);
  loop {
    let mut line = Row::new().spacing(metrics::QUICK_GAP).width(Fill);
    let mut filled = 0;
    for cell in tiles.by_ref().take(metrics::QUICK_COLUMNS) {
      line = line.push(cell);
      filled += 1;
    }
    if filled == 0 {
      break;
    }
    // `minmax(0, 1fr)` columns: an incomplete row keeps the width of the others.
    for _ in filled..metrics::QUICK_COLUMNS {
      line = line.push(space().width(Fill));
    }
    grid = grid.push(line);
    if filled < metrics::QUICK_COLUMNS {
      break;
    }
  }
  section(
    roles,
    icons::HISTORY,
    app.i18n.t("Jump back in"),
    None,
    grid.into(),
    false,
  )
}

/// `row.innerHTML = <spinner>`: 48 px container with `surface-container` background, centered, 24 px margin.
fn big_spinner<'a>(roles: Roles, elapsed: Duration) -> Element<'a, Message> {
  let disc = container(spinner(metrics::SPINNER_BIG_SVG, roles, elapsed))
    .padding(tokens::css(6.0))
    .style(move |_| {
      container::Style::default()
        .background(roles.container)
        .border(border::rounded(tokens::radius::FULL))
    });
  container(disc)
    .center_x(Fill)
    .padding(Padding::from([metrics::SPINNER_BIG_MARGIN, 0.0]))
    .into()
}

fn trending_section<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  let home = &app.ui.home;
  if home.offline {
    return None;
  }
  let body = if home.trending.is_empty() {
    if !home.trending_loading {
      return None;
    }
    big_spinner(roles, app.trending_spinner.elapsed(app.now))
  } else {
    let show_explicit = app.settings.show_explicit;
    card_row(
      app,
      roles,
      HomeRow::Trending,
      home.trending.len().min(TRENDING_CARDS),
      move |index| {
        let track = &home.trending[index];
        card(
          app,
          roles,
          Card {
            row: HomeRow::Trending,
            index,
            cover: Cover::Url(track.thumb_url()),
            title: app.i18n.name(track.title_text()).to_string(),
            sub: app.i18n.name(&track.artist_text()).to_string(),
            explicit: show_explicit && track.is_explicit(),
            message: Some(ui(UiMessage::RowActivated(ListId::Trending, index))),
            play: None,
            menu: Some(CardMenu::Row(ListId::Trending, index)),
          },
        )
      },
      RowSize::CARDS,
    )
  };
  Some(section(
    roles,
    icons::SECTION_TRENDING,
    app.i18n.t("Trending now"),
    None,
    body,
    !home.trending.is_empty(),
  ))
}

/// One song of a grid: its rank in a chart, small cover, title and artist.
/// Cover of a song tile; those of the charts have none of the listener's own.
fn tile_cover(app: &App, row_id: HomeRow, track: &Track) -> Option<String> {
  if row_id == HomeRow::Chart {
    track.thumb_url()
  } else {
    app.cover_of(track)
  }
}

fn song_tile<'a>(
  app: &App,
  roles: Roles,
  (row_id, list): (HomeRow, ListId),
  index: usize,
  track: &Track,
) -> Element<'a, Message> {
  let key = (row_id, index);
  let hovered = app.ui.home.hover == Some(key);
  let radius = border::Radius::from(metrics::GRID_RADIUS);
  let cover: Element<'a, Message> = tile_cover(app, row_id, track)
    .and_then(|url| app.images.get(&ImageKey::new(&url, SIZE_ROW)))
    .map_or_else(
      || flat(SONG_COVER, SONG_COVER, roles.high, radius, None),
      |handle| {
        image(handle.clone())
          .width(SONG_COVER)
          .height(SONG_COVER)
          .content_fit(ContentFit::Cover)
          .border_radius(radius)
          .into()
      },
    );
  let fade = text_fade(app, roles).map(|page| if hovered { roles.high } else { page });
  let title_height = tokens::text::CARD_TITLE * metrics::TEXT_LINE;
  let sub_height = tokens::text::SUBTITLE * metrics::TEXT_LINE;
  let sub = line(
    app.i18n.name(&track.artist_text()).to_string(),
    tokens::text::SUBTITLE,
    fonts::UI,
    roles.variant,
  );
  let sub = if app.settings.show_explicit && track.is_explicit() {
    row![explicit_badge(roles), space().width(tokens::css(6.0)), sub]
      .align_y(Vertical::Center)
      .into()
  } else {
    sub
  };
  let lines = column![
    faded(
      line(
        app.i18n.name(track.title_text()).to_string(),
        tokens::text::CARD_TITLE,
        fonts::SEMIBOLD,
        roles.on_surface
      ),
      title_height,
      fade
    ),
    faded(sub, sub_height, fade),
  ];
  let side = (SONG_HEIGHT - SONG_COVER) / 2.0;
  let rank = (row_id == HomeRow::Chart).then(|| {
    let rank = track
      .extra
      .get("no")
      .and_then(serde_json::Value::as_u64)
      .unwrap_or(index as u64 + 1);
    container(line(
      rank.to_string(),
      tokens::text::CARD_TITLE,
      fonts::SEMIBOLD,
      roles.variant,
    ))
    .center_x(SONG_RANK)
  });
  let body = Row::new()
    .push(rank)
    .push(cover)
    .push(container(lines).width(Fill))
    .spacing(metrics::TILE_GAP)
    .padding(Padding::from([side, side]))
    .align_y(Vertical::Center);
  let message = ui(UiMessage::RowActivated(list, index));
  let widget = button(body)
    .padding(0)
    .width(SONG_COLUMN)
    .height(SONG_HEIGHT)
    .style(move |_, status| {
      let hot = hovered || matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: hot.then_some(Background::Color(roles.high)),
        text_color: roles.on_surface,
        border: border::rounded(metrics::TILE_RADIUS),
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  mouse_area(
    focusable(widget)
      .on_activate(Some(message))
      .on_context(move |position| ui(UiMessage::RowMenu(list, index, position)))
      .radius(metrics::TILE_RADIUS),
  )
  .on_enter(ui(UiMessage::HomeHover(row_id, index, true)))
  .on_exit(ui(UiMessage::HomeHover(row_id, index, false)))
  .into()
}

/// "Radio" pill of the "For you" header: the row, then more without end.
fn radio_button<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let message = Message::Player(PlayerMessage::PlayMyWave);
  let height = metrics::REFRESH;
  let label = row![
    icons::glyph_px(icons::RADIO, 14.0),
    text(app.i18n.t("Radio"))
      .size(tokens::text::SUBTITLE)
      .font(fonts::SEMIBOLD)
      .wrapping(Wrapping::None),
  ]
  .spacing(tokens::css(6.0))
  .align_y(Vertical::Center);
  let widget = button(container(label).center_y(Fill))
    .padding(Padding::from([0.0, tokens::css(14.0)]))
    .height(height)
    .style(pill_style(roles, height))
    .on_press(message.clone());
  named(
    "home-radio",
    focusable(widget)
      .on_activate(Some(message))
      .radius(height / 2.0),
  )
}

/// Columns of four songs that scroll sideways.
pub(super) fn song_grid<'a>(
  app: &'a App,
  roles: Roles,
  row_id: HomeRow,
  list: ListId,
  songs: &'a [Track],
) -> Element<'a, Message> {
  let rows = SONG_ROWS as f32;
  card_row(
    app,
    roles,
    row_id,
    songs.len().div_ceil(SONG_ROWS),
    move |column_index| {
      let first = column_index * SONG_ROWS;
      Column::with_children(
        songs
          .iter()
          .enumerate()
          .skip(first)
          .take(SONG_ROWS)
          .map(|(index, track)| song_tile(app, roles, (row_id, list), index, track)),
      )
      .spacing(SONG_SPACING)
      .width(SONG_COLUMN)
      .into()
    },
    RowSize {
      item_width: SONG_COLUMN,
      gap: metrics::CARD_GAP,
      height: rows * SONG_PITCH - SONG_SPACING,
      middle: (rows * SONG_PITCH - SONG_SPACING) / 2.0,
    },
  )
}

/// Why a column of "For you" is there: one line, the whole text on hover when it is cut.
fn reason_header<'a>(app: &App, roles: Roles, artist: Option<&str>) -> Element<'a, Message> {
  let height = tokens::text::SUBTITLE * metrics::TEXT_LINE;
  let Some(artist) = artist else {
    return space().width(SONG_COLUMN).height(height).into();
  };
  let picked = app
    .data
    .starter_artists
    .iter()
    .any(|starter| starter.name == artist);
  let reason = if picked {
    "Because you like {artist}"
  } else {
    "Because you listened to {artist}"
  };
  column_header(app.i18n.t(reason).replace("{artist}", artist), roles)
}

/// One line over a column, cut with the whole of it on hover.
fn column_header<'a>(whole: String, roles: Roles) -> Element<'a, Message> {
  let height = tokens::text::SUBTITLE * metrics::TEXT_LINE;
  // Aligned with the covers under it.
  let side = (SONG_HEIGHT - SONG_COVER) / 2.0;
  let shown = ellipsize(
    &whole,
    tokens::text::SUBTITLE,
    fonts::SEMIBOLD,
    SONG_COLUMN - 2.0 * side,
  );
  let cut = shown != whole;
  let header = container(line(
    shown,
    tokens::text::SUBTITLE,
    fonts::SEMIBOLD,
    roles.variant,
  ))
  .padding(Padding::ZERO.left(side))
  .width(SONG_COLUMN)
  .height(height)
  .into();
  if cut { tip(header, whole) } else { header }
}

/// The row of an account, sorted here: each column says why.
fn sorted_account(mixes: &SongMixes) -> bool {
  mixes.because.values().any(|reason| reason == FROM_ACCOUNT)
}

/// Header of a column of "For you": why the engine proposes it, or the artist of its radio.
fn for_you_header<'a>(
  app: &App,
  roles: Roles,
  reason: Option<&str>,
  engine: bool,
) -> Element<'a, Message> {
  if !engine {
    return reason_header(app, roles, reason);
  }
  column_header(
    match reason {
      None => app.i18n.t("More to discover").to_string(),
      Some(FROM_LIBRARY) => app.i18n.t("Never played from your library").to_string(),
      Some(FROM_ACCOUNT) => app.i18n.t("From YouTube Music").to_string(),
      Some(artist) => app
        .i18n
        .t("Because you listened to {artist}")
        .replace("{artist}", artist),
    },
    roles,
  )
}

/// "For you": columns of the songs of the same reason, under it.
fn for_you_grid<'a>(app: &'a App, roles: Roles, songs: &'a [Track]) -> Element<'a, Message> {
  let mixes = app.data.song_mixes.as_ref();
  let engine = mixes
    .is_some_and(|mixes| mixes.source.as_deref() == Some(SOURCE_TASTE) || sorted_account(mixes));
  let columns = mixes.map_or_else(Vec::new, |mixes| columns(songs, &mixes.because));
  let reasons = engine || columns.iter().any(|(_, reason)| reason.is_some());
  let header = if reasons {
    tokens::text::SUBTITLE * metrics::TEXT_LINE + SONG_SPACING
  } else {
    0.0
  };
  card_row(
    app,
    roles,
    HomeRow::Songs,
    columns.len(),
    move |at| {
      let (range, reason) = columns[at].clone();
      Column::new()
        .push(reasons.then(|| for_you_header(app, roles, reason, engine)))
        .extend(range.map(|index| {
          let row = (HomeRow::Songs, ListId::SongMixes);
          song_tile(app, roles, row, index, &songs[index])
        }))
        .spacing(SONG_SPACING)
        .width(SONG_COLUMN)
        .into()
    },
    RowSize {
      item_width: SONG_COLUMN,
      gap: metrics::CARD_GAP,
      height: header + SONG_ROWS as f32 * SONG_PITCH - SONG_SPACING,
      middle: header + (SONG_ROWS as f32 * SONG_PITCH - SONG_SPACING) / 2.0,
    },
  )
}

/// Tells the app once this spot has stayed on the screen, and when it leaves. A `scrollable` tells its content of its
/// own area only: a spot inside the row says nothing of the page.
fn watch<'a>(key: (u32, usize), message: impl Fn(bool) -> NowMessage) -> Element<'a, Message> {
  let shown = ui(UiMessage::Now(message(true)));
  sensor(space().width(1.0).height(1.0))
    .key(key)
    .delay(SEEN_AFTER)
    .on_show(move |_| shown.clone())
    // Without it, a spot that leaves before the delay would still be told.
    .on_hide(ui(UiMessage::Now(message(false))))
    .into()
}

/// A tile of "Right now": the whole title and artist on hover when one is cut.
fn now_tile<'a>(app: &App, roles: Roles, index: usize, track: &Track) -> Element<'a, Message> {
  let tile = song_tile(app, roles, (HomeRow::Now, ListId::Now), index, track);
  let side = (SONG_HEIGHT - SONG_COVER) / 2.0;
  let room = SONG_COLUMN - 2.0 * side - SONG_COVER - metrics::TILE_GAP;
  let title = app.i18n.name(track.title_text());
  let artist = track.artist_text();
  let artist = app.i18n.name(&artist);
  let cut = |text: &str, size, font| ellipsize(text, size, font, room) != text;
  if cut(title, tokens::text::CARD_TITLE, fonts::SEMIBOLD)
    || cut(artist, tokens::text::SUBTITLE, fonts::UI)
  {
    tip(tile, format!("{title}\n{artist}"))
  } else {
    tile
  }
}

/// The place of a tile still to come: its cover alone.
fn blank_tile<'a>(roles: Roles) -> Element<'a, Message> {
  let side = (SONG_HEIGHT - SONG_COVER) / 2.0;
  let radius = border::Radius::from(metrics::GRID_RADIUS);
  container(flat(SONG_COVER, SONG_COVER, roles.high, radius, None))
    .padding(Padding::from([side, side]))
    .width(SONG_COLUMN)
    .height(SONG_HEIGHT)
    .into()
}

/// "Right now": known songs in columns of four, each under its reason.
fn now_section<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  let now = &app.ui.home.now;
  let list = &now.list;
  let waiting = app.now_waiting();
  let filled = list.tracks.len() >= MIN_SONGS;
  if !filled && !waiting {
    return None;
  }
  let serial = now.serial;
  // Without a word to say over any column, no line is kept for it.
  let titled = filled && list.columns.iter().any(|one| one.reason.label().is_some());
  let line = tokens::text::SUBTITLE * metrics::TEXT_LINE;
  let header = if titled { line + SONG_SPACING } else { 0.0 };
  let songs = SONG_ROWS as f32 * SONG_PITCH - SONG_SPACING;
  let height = header + songs;
  let count = if filled {
    list.columns.len()
  } else {
    WAITING_COLUMNS
  };
  let columns = card_row(
    app,
    roles,
    HomeRow::Now,
    count,
    move |at| {
      let Some(spec) = list.columns.get(at).filter(|_| filled) else {
        return Column::new()
          .extend((0..SONG_ROWS).map(|_| blank_tile(roles)))
          .spacing(SONG_SPACING)
          .width(SONG_COLUMN)
          .into();
      };
      // Beside titled columns, the line of an untitled one stays blank: the songs of a row are level.
      let title = titled.then(|| match spec.reason.label() {
        Some(label) => column_header(app.i18n.t(label), roles),
        None => space().height(line).into(),
      });
      let column = Column::new()
        .push(title)
        .extend(spec.range.clone().filter_map(|index| {
          let track = list.tracks.get(index)?;
          Some(now_tile(app, roles, index, track))
        }))
        .spacing(SONG_SPACING)
        .width(SONG_COLUMN);
      // Its middle: a column cut by the edge of the row counts when more than half of it shows.
      let spot = watch((serial, at), move |seen| NowMessage::Column(at, seen));
      stack![column, container(spot).center_x(SONG_COLUMN)].into()
    },
    RowSize {
      item_width: SONG_COLUMN,
      gap: metrics::CARD_GAP,
      height,
      middle: header + songs / 2.0,
    },
  );
  // The middle line of the row: it counts when more than half of it is on the page.
  let spot = watch((serial, 0), NowMessage::Row);
  let body = stack![columns, container(spot).center_y(height)]
    .width(Fill)
    .height(height);
  let refresh = tip(
    named(
      "home-now-refresh",
      icon_pill(
        roles,
        icons::SP_REFRESH,
        metrics::REFRESH_ICON,
        metrics::REFRESH,
        ui(UiMessage::Now(NowMessage::Refresh)),
      ),
    ),
    app.i18n.t(tips::REFRESH),
  );
  Some(section(
    roles,
    icons::HISTORY,
    app.i18n.t("Right now"),
    Some(refresh),
    body.into(),
    false,
  ))
}

/// Texte de `.fav-artist-plays`.
fn plays_text(i18n: &I18n, plays: f64, fans: f64) -> String {
  if plays > 0.0 {
    let key = if (plays - 1.0).abs() < f64::EPSILON {
      "1 play"
    } else {
      "{count} plays"
    };
    i18n.t(key).replace("{count}", &i18n.compact(plays))
  } else if fans > 0.0 {
    i18n.t("{n} listeners").replace("{n}", &i18n.compact(fans))
  } else {
    i18n.t("{count} plays").replace("{count}", "0")
  }
}

fn artist_card<'a>(
  app: &App,
  roles: Roles,
  index: usize,
  artist: &crate::user_data::FavoriteArtist,
) -> Element<'a, Message> {
  let hovered = app.ui.home.hover == Some((HomeRow::Artists, index));
  let side = metrics::ARTIST_CIRCLE;
  let round = border::Radius::from(side / 2.0);
  let circle: Element<'a, Message> = match artist.avatar.as_deref() {
    Some(url) if !url.is_empty() => loaded(app, url, side, side, round)
      .unwrap_or_else(|| flat(side, side, roles.high, round, None)),
    // `onerror` : disque `#2a2a2a` de l'image de secours.
    _ => flat(side, side, Color::from_rgb8(0x2a, 0x2a, 0x2a), round, None),
  };
  let plays = artist
    .extra
    .get("plays")
    .and_then(serde_json::Value::as_f64)
    .unwrap_or(0.0);
  let pill = container(
    row![
      icons::glyph_px(icons::SP_PLAYS, 10.0),
      text(plays_text(&app.i18n, plays, artist.fans.unwrap_or(0.0)))
        .size(metrics::PLAYS_TEXT)
        .font(fonts::SEMIBOLD)
        .wrapping(Wrapping::None),
    ]
    .spacing(metrics::PLAYS_GAP)
    .align_y(Vertical::Center),
  )
  .padding(Padding::from([
    metrics::PLAYS_PADDING_Y,
    metrics::PLAYS_PADDING_X,
  ]))
  .style(move |_| {
    container::Style::default()
      .background(roles.highest)
      .color(roles.on_surface)
      .border(border::rounded(tokens::radius::FULL))
  });
  // `.fav-artist-card:hover .fav-artist-plays { opacity: 0 }`.
  let layers = if hovered {
    stack![circle]
  } else {
    stack![
      circle,
      container(pill)
        .width(Fill)
        .height(Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Bottom)
        .padding(Padding::ZERO.bottom(metrics::PLAYS_BOTTOM)),
    ]
  }
  .width(side)
  .height(side);
  let name = faded(
    line(
      artist.name.clone(),
      metrics::ARTIST_NAME_TEXT,
      fonts::SEMIBOLD,
      roles.on_surface,
    ),
    metrics::ARTIST_NAME_TEXT * metrics::TEXT_LINE,
    text_fade(app, roles),
  );
  let body = column![
    layers,
    container(name)
      .width(side)
      .padding(Padding::ZERO.top(metrics::ARTIST_NAME_GAP)),
  ]
  .align_x(Horizontal::Center)
  .width(metrics::ARTIST_WIDTH);
  let message = ui(UiMessage::OpenFollowedArtist(index));
  let widget = button(body)
    .padding(0)
    .width(metrics::ARTIST_WIDTH)
    .style(|_, _| button::Style::default())
    .on_press(message.clone());
  mouse_area(
    focusable(widget)
      .on_activate(Some(message))
      .radius(side / 2.0),
  )
  .on_enter(ui(UiMessage::HomeHover(HomeRow::Artists, index, true)))
  .on_exit(ui(UiMessage::HomeHover(HomeRow::Artists, index, false)))
  .into()
}

/// New releases of followed artists, above the artists row: avatar, title, then type, artist and date.
fn releases_section<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  let releases = &app.data.new_releases;
  if releases.is_empty() {
    return None;
  }
  let count = releases.len();
  let body = card_row(
    app,
    roles,
    HomeRow::Releases,
    count,
    move |index| {
      // Newest first: the list grows at the end.
      let release = &releases[count - 1 - index];
      let avatar = app
        .data
        .favorite_artists
        .iter()
        .find(|artist| artist.name == release.artist)
        .and_then(|artist| artist.avatar.clone())
        .filter(|url| !url.is_empty());
      let sub = [&release.primary_type, &release.artist, &release.date]
        .into_iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
      card(
        app,
        roles,
        Card {
          row: HomeRow::Releases,
          index,
          cover: Cover::Url(avatar),
          title: release.title.clone(),
          sub,
          explicit: false,
          message: Some(ui(UiMessage::OpenRelease(release.rgid.clone()))),
          play: None,
          menu: Some(CardMenu::List(ListRef::Album(Box::new(SavedAlbum {
            title: Some(release.title.clone()),
            artist: Some(release.artist.clone()),
            kind: Some(release.primary_type.clone()).filter(|kind| !kind.is_empty()),
            ..SavedAlbum::default()
          })))),
        },
      )
    },
    RowSize::CARDS,
  );
  let dismiss = button(
    text(app.i18n.t("Dismiss all"))
      .size(tokens::text::SUBTITLE)
      .font(fonts::SEMIBOLD)
      .wrapping(Wrapping::None),
  )
  .padding(Padding::from([tokens::css(6.0), tokens::css(14.0)]))
  .style(pill_style(roles, tokens::css(32.0)))
  .on_press(ui(UiMessage::DismissReleases));
  Some(section(
    roles,
    icons::SECTION_TRENDING,
    app.i18n.t("New releases"),
    Some(dismiss.into()),
    body,
    true,
  ))
}

fn artists_section<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  let artists = app.data.followed_artists();
  if artists.is_empty() {
    return None;
  }
  let height = metrics::ARTIST_CIRCLE
    + metrics::ARTIST_NAME_GAP
    + metrics::ARTIST_NAME_TEXT * metrics::TEXT_LINE
    + metrics::ROW_PADDING_BOTTOM;
  let body = card_row(
    app,
    roles,
    HomeRow::Artists,
    artists.len(),
    move |index| artist_card(app, roles, index, artists[index]),
    RowSize {
      item_width: metrics::ARTIST_WIDTH,
      gap: metrics::ARTIST_GAP,
      height,
      middle: metrics::ARTIST_CIRCLE / 2.0,
    },
  );
  Some(section(
    roles,
    icons::SECTION_ARTISTS,
    app.i18n.t("Favorite artists"),
    None,
    body,
    false,
  ))
}

/// Pastille primaire `.btn-pill-primary` : plein `primary`, rayon de 18 px au survol, calque `--hl`.
pub(super) fn primary_pill_style(roles: Roles) -> impl Fn(&Theme, button::Status) -> button::Style {
  move |theme, status| {
    let (share, radius) = match status {
      button::Status::Hovered => (0.08, tokens::css(18.0)),
      button::Status::Pressed => (0.12, tokens::css(12.0)),
      _ => (0.0, tokens::radius::FULL),
    };
    button::Style {
      background: Some(Background::Color(overlay(
        roles.primary,
        roles.on_surface,
        share,
      ))),
      text_color: roles.on_primary,
      border: outline(theme, status, radius),
      ..button::Style::default()
    }
  }
}

/// Fill of the cards above the sections. Immersive: translucent like the "Jump back in" tiles, not an opaque block on
/// the backdrop.
pub(super) fn card_background(app: &App, roles: Roles) -> Color {
  if app.immersive_active() {
    Color {
      a: app.immersive_panel_alpha(),
      ..roles.high
    }
  } else {
    roles.container
  }
}

/// Import promo (`initSpotifyPromo`): hidden once closed or as soon as a playlist exists.
#[must_use]
pub fn spotify_promo(app: &App) -> Option<Element<'_, Message>> {
  if !app.spotify_promo_visible() {
    return None;
  }
  let roles = Roles::of(app);
  let card = responsive(move |size: Size| {
    // The closure runs at layout time, outside the view scope the buttons read.
    crate::motion::with_view_scope(&app.ui.controls, app.now, || {
      promo_card(app, roles, size.width < metrics::PROMO_STACK_WIDTH)
    })
  });
  Some(card.height(Length::Shrink).into())
}

/// The import card, on one line or, `stacked`, on two: brands and close, then text and button.
fn promo_card<'a>(app: &'a App, roles: Roles, stacked: bool) -> Element<'a, Message> {
  let badge = |glyph: &'static str, color_box: Color| -> Element<'a, Message> {
    container(icons::glyph(glyph, 20.0))
      .width(metrics::PROMO_ICON_BOX)
      .height(metrics::PROMO_ICON_BOX)
      .align_x(Horizontal::Center)
      .align_y(Vertical::Center)
      .style(move |_| {
        container::Style::default()
          .background(color_box)
          .border(border::rounded(tokens::radius::FULL))
      })
      .into()
  };
  let brands = Row::with_children(
    [
      icons::PROMO_SPOTIFY,
      icons::PROMO_YTMUSIC,
      icons::PROMO_SOUNDCLOUD,
      icons::PROMO_APPLE,
      icons::PROMO_YANDEX,
    ]
    .map(|glyph| badge(glyph, roles.high)),
  )
  .spacing(metrics::PROMO_ICON_GAP);
  let texts = column![
    text(
      app
        .i18n
        .t("Import your music from Spotify, YouTube Music, SoundCloud, Apple & Yandex Music!")
    )
    .size(metrics::PROMO_TITLE)
    .font(fonts::BOLD),
    text(app.i18n.t(
      "Transfer your playlists and liked songs in a few clicks in Settings \u{2192} Integrations"
    ))
    .size(metrics::PROMO_SUB)
    .color(roles.outline),
  ]
  .spacing(metrics::PROMO_TEXT_GAP)
  .width(Fill);
  let open = Message::Ui(UiMessage::SpotifyPromoOpen);
  let open_button = button(
    text(app.i18n.t("Open Integrations"))
      .size(metrics::PROMO_BUTTON_TEXT)
      .font(fonts::MEDIUM),
  )
  .padding(Padding::from([
    metrics::PROMO_BUTTON_PADDING_Y,
    metrics::PROMO_BUTTON_PADDING_X,
  ]))
  .style(primary_pill_style(roles))
  .on_press(open.clone());
  let open_button = focusable(open_button)
    .ripple("Open Integrations", roles.on_primary, tokens::css(18.0))
    .on_activate(Some(open))
    .radius(tokens::css(18.0));
  let close = tip(
    icon_pill(
      roles,
      icons::CLOSE,
      metrics::PROMO_CLOSE_ICON,
      metrics::PROMO_CLOSE,
      Message::Ui(UiMessage::SpotifyPromoClose),
    ),
    app.i18n.t(tips::CLOSE),
  );
  let content: Element<'a, Message> = if stacked {
    column![
      row![brands, space().width(Fill), close].align_y(Vertical::Center),
      row![texts, open_button]
        .spacing(metrics::PROMO_GAP)
        .align_y(Vertical::Center),
    ]
    .spacing(metrics::PROMO_GAP)
    .into()
  } else {
    row![brands, texts, open_button, close]
      .spacing(metrics::PROMO_GAP)
      .align_y(Vertical::Center)
      .into()
  };
  let background = card_background(app, roles);
  container(content)
    .padding(Padding::from([
      metrics::PROMO_PADDING_Y,
      metrics::PROMO_PADDING_X,
    ]))
    .width(Length::Fill)
    .style(move |_| {
      container::Style::default()
        .background(background)
        .color(roles.on_surface)
        .border(border::rounded(metrics::PROMO_RADIUS))
    })
    .into()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn track(thumbnail: Option<&str>) -> Track {
    Track {
      thumbnail: thumbnail.map(str::to_string),
      ..Track::default()
    }
  }

  fn mix(thumbs: &[Option<&str>]) -> DailyMix {
    DailyMix {
      tracks: thumbs.iter().map(|thumb| track(*thumb)).collect(),
      ..DailyMix::default()
    }
  }

  #[test]
  fn a_mix_card_is_a_mosaic_of_four_distinct_covers_else_one() {
    let four = mix(&[
      Some("a"),
      Some("a"),
      Some("b"),
      None,
      Some("c"),
      Some("d"),
      Some("e"),
    ]);
    assert!(matches!(mix_card_cover(&four), Cover::Grid(urls) if urls == ["a", "b", "c", "d"]));
    let two = mix(&[None, Some("b"), Some("a"), Some("b")]);
    assert!(matches!(mix_card_cover(&two), Cover::Url(Some(url)) if url == "b"));
    assert!(matches!(mix_card_cover(&mix(&[None])), Cover::Url(None)));
    let web = mix(&[Some("https://covers.invalid/a.jpg")]);
    assert!(
      matches!(mix_card_cover(&web), Cover::Url(Some(url)) if url == "https://covers.invalid/a.jpg")
    );
  }

  /// Every cover is that of its video, as none of these songs has an address of its own.
  #[test]
  fn covers_are_asked_for_the_songs_and_mixes_on_screen_only() {
    let songs: Vec<Track> = (0..24)
      .map(|n| Track {
        id: Some(format!("video{n:06}")),
        title: Some(format!("Song {n}")),
        platform: Some("ytmusic".to_string()),
        ..Track::default()
      })
      .collect();
    let cover = |n: usize| format!("https://i.ytimg.com/vi/video{n:06}/hqdefault.jpg");
    let mut app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      I18n::default(),
    );
    app.window.resized(Size::new(1280.0, 720.0));
    let now = &mut app.ui.home.now.list;
    now.tracks = songs.clone();
    now.columns = (0..6)
      .map(|at| crate::now_row::NowColumn {
        range: at * 4..at * 4 + 4,
        reason: crate::now_row::Reason::Good,
      })
      .collect();
    app.data.song_mixes = Some(SongMixes {
      tracks: songs.clone(),
      source: Some(SOURCE_TASTE.to_string()),
      ..SongMixes::default()
    });
    app.data.daily_mixes = Some(crate::user_data::DailyMixes {
      day: None,
      mixes: (0..12)
        .map(|n| DailyMix {
          tracks: songs[n * 2..n * 2 + 2].to_vec(),
          ..DailyMix::default()
        })
        .collect(),
    });
    let wanted = |app: &App| -> Vec<bool> {
      let images = app.wanted_images();
      let asked = |n| images.iter().any(|key| key.url == cover(n));
      (0..24).map(asked).collect()
    };
    assert_eq!(wanted(&app), [false; 24], "the page has shown nothing yet");
    for row in [HomeRow::Now, HomeRow::Songs, HomeRow::Made] {
      app.update(ui(UiMessage::HomeRowSeen(row, true)));
      let start = wanted(&app);
      assert!(start[0] && start[3], "{row:?}");
      assert!(!start[23], "{row:?}: out of the row");
      app.update(ui(UiMessage::HomeRowScrolled(row, 5000.0)));
      app.update(ui(UiMessage::HomeRowScrolled(row, 1200.0)));
      let end = wanted(&app);
      assert!(end[23] && !end[0], "{row:?}: scrolled");
      app.update(ui(UiMessage::HomeRowSeen(row, false)));
      assert_eq!(wanted(&app), [false; 24], "{row:?}: off the page");
    }
  }

  #[test]
  fn counts_are_compacted_like_intl() {
    let english = I18n::load("en", std::path::Path::new(""));
    assert_eq!(english.compact(950.0), "950");
    assert_eq!(english.compact(1_000.0), "1K");
    assert_eq!(english.compact(1_250.0), "1.3K");
    assert_eq!(english.compact(3_400_000.0), "3.4M");
  }

  #[test]
  fn the_artist_pill_prefers_plays_then_listeners() {
    let english = I18n::load("en", std::path::Path::new(""));
    assert_eq!(plays_text(&english, 1.0, 9.0), "1 play");
    assert_eq!(plays_text(&english, 2_500.0, 9.0), "2.5K plays");
    assert_eq!(plays_text(&english, 0.0, 12_000.0), "12K listeners");
    assert_eq!(plays_text(&english, 0.0, 0.0), "0 plays");
  }

  #[test]
  fn the_spinner_falls_back_to_its_base_arc_when_reduced() {
    assert_eq!(
      Spinner::pose(Duration::from_millis(350), true),
      (80.0, 0.0, 0.0)
    );
    let (dash, offset, spin) = Spinner::pose(Duration::from_millis(350), false);
    assert!(
      (dash - 45.5).abs() < 0.1 && (offset + 17.5).abs() < 0.1,
      "{dash} {offset}"
    );
    assert!((spin - std::f32::consts::FRAC_PI_2).abs() < 1e-4);
  }

  #[test]
  fn the_spinner_arc_grows_then_vanishes_like_the_keyframes() {
    let (dash, offset) = Spinner::dash(0.0);
    assert!((dash - 1.0).abs() < 1e-4 && offset.abs() < 1e-4);
    let (dash, offset) = Spinner::dash(0.5);
    assert!((dash - 90.0).abs() < 1e-3 && (offset + 35.0).abs() < 1e-3);
    let (dash, offset) = Spinner::dash(1.0);
    assert!((dash - 90.0).abs() < 1e-3 && (offset + 125.0).abs() < 1e-3);
  }

  #[test]
  fn the_dash_uses_ease_in_out_on_each_segment() {
    // `cubic-bezier(.42,0,.58,1)` is 0.5 at the middle (symmetric) and stays under the diagonal at the quarter (0.129 against 0.25).
    let (dash, offset) = Spinner::dash(0.125);
    let e = bezier_ease(metrics::SPINNER_DASH_CURVE, 0.25);
    assert!((e - 0.129).abs() < 0.002, "{e}");
    assert!((dash - (1.0 + 89.0 * e)).abs() < 1e-3 && (offset + 35.0 * e).abs() < 1e-3);
    // Second segment: the progress restarts from 0 to 50 %.
    let (dash, offset) = Spinner::dash(0.75);
    assert!(
      (dash - 90.0).abs() < 1e-3 && (offset + 80.0).abs() < 0.02,
      "{offset}"
    );
  }

  #[test]
  fn the_progress_wraps_every_1400_ms() {
    assert!((Spinner::progress(Duration::from_millis(700)) - 0.5).abs() < 1e-4);
    assert!(Spinner::progress(Duration::from_millis(1400)) < 1e-4);
    assert!((Spinner::progress(Duration::from_millis(2100)) - 0.5).abs() < 1e-4);
  }
}
