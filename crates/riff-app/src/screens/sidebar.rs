//! Expanded sidebar of Riff 44.1.1: "Home" and "Explore", tabs, library and bottom icon bar
//! (`index.html:393-516`, `styles.css:11203-11700`). Riff's dimensions are in CSS pixels:
//! toutes passent par [`tokens::css`].
//!
//! In this layout Riff hides the `nav-item` entries (Liked songs, Albums, My files,
//! History, Settings). Leurs destinations restent atteignables : voir [`screen_link`].

use super::Screen;
use super::chrome::tip;
use super::common::{list_context, playlist_cover_url};
use super::right_panel::{ellipsize, text_width};
use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::folders::{FolderMessage, PlaylistDrag, SideRow, drop_folder, folder_label, side_rows};
use crate::images::{ImageKey, SIZE_ROW};
use crate::motion::ViewPose;
use crate::theme::tokens::{self, css as z, sidebar as sb};
use crate::theme::{fonts, icons};
use crate::ui::{ListId, ListRef, SidebarTab, TrackCommand, UiMessage};
use crate::ui_ids::named;
use crate::update::tab_title;
use crate::user_data::{Playlist, SidebarFolder, Track};
use crate::widgets::button::outlined;
use crate::widgets::focus::focusable;
use crate::widgets::view_transition::view_transition;
use iced::alignment::{Horizontal, Vertical};
use iced::mouse;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::{LineHeight, Shaping, Wrapping};
use iced::widget::{
  Column, Row, button, column, container, image, mouse_area, responsive, row, scrollable, space,
  stack, text,
};
use iced::{
  Background, Color, ContentFit, Element, Fill, Font, Gradient, Padding, Point, Radians, Theme,
  border, gradient,
};
use material_colors::color::Rgb;

/// Riff color roles used by the bar (`--md-sys-color-*`).
#[derive(Clone, Copy)]
struct Roles {
  on_surface: Color,
  variant: Color,
  outline: Color,
  outline_variant: Color,
  secondary_container: Color,
  primary: Color,
  on_primary: Color,
  highest: Color,
  high: Color,
}

pub(super) fn rgb(color: Rgb) -> Color {
  Color::from_rgb8(color.red, color.green, color.blue)
}

impl Roles {
  fn of(app: &App) -> Self {
    let s = &app.theme.scheme;
    Self {
      on_surface: rgb(s.on_surface),
      variant: rgb(s.on_surface_variant),
      outline: rgb(s.outline),
      outline_variant: rgb(s.outline_variant),
      secondary_container: rgb(s.secondary_container),
      primary: rgb(s.primary),
      on_primary: rgb(s.on_primary),
      highest: rgb(s.surface_container_highest),
      high: rgb(s.surface_container_high),
    }
  }
}

/// `color-mix(in srgb, a share%, b)`.
fn mix(a: Color, b: Color, share: f32) -> Color {
  Color::from_rgb(
    a.r * share + b.r * (1.0 - share),
    a.g * share + b.g * (1.0 - share),
    a.b * share + b.b * (1.0 - share),
  )
}

pub(super) fn faded(color: Color, alpha: f32) -> Color {
  Color {
    a: color.a * alpha,
    ..color
  }
}

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

/// CSS angle to iced angle: both count from the top, clockwise
/// (`Radians::to_distance`, `iced_core` 0.14.0 : direction `(sin a, -cos a)`).
fn css_angle(degrees: f32) -> Radians {
  Radians(degrees.to_radians())
}

/// What a navigation line is made of, smaller when two share the width.
#[derive(Clone, Copy)]
struct NavSize {
  icon: f32,
  text: f32,
  gap: f32,
  padding: f32,
}

impl NavSize {
  fn of(side_by_side: bool) -> Self {
    if side_by_side {
      Self {
        icon: 16.0,
        text: sb::NAV_TEXT_SHARED,
        gap: sb::NAV_GAP_SHARED,
        padding: sb::NAV_GAP_SHARED,
      }
    } else {
      Self {
        icon: 20.0,
        text: sb::NAV_TEXT,
        gap: sb::NAV_GAP,
        padding: sb::NAV_PADDING_X,
      }
    }
  }

  /// Room left to the name in a bar `width` wide.
  fn room(self, width: f32, side_by_side: bool) -> f32 {
    let inner = width - 2.0 * sb::PADDING_X;
    let line = if side_by_side {
      (inner - sb::NAV_SPACING) / 2.0
    } else {
      inner
    };
    line - 2.0 * self.padding - self.icon - self.gap
  }
}

/// A line of the navigation: icon and name, the screen shown standing out.
fn nav_line<'a>(
  app: &App,
  c: Roles,
  screen: Screen,
  (width, side_by_side): (f32, bool),
) -> Element<'a, Message> {
  // The page of a mood belongs to "Explore".
  let current = app.screen == screen || (screen == Screen::Explore && app.screen == Screen::Mood);
  let (glyph, id) = if screen == Screen::Home {
    (icons::HOME, "nav-home")
  } else {
    (icons::EXPLORE, "nav-explore")
  };
  let size = NavSize::of(side_by_side);
  let label = ellipsize(
    &app.i18n.t(screen.title_key()),
    size.text,
    fonts::SEMIBOLD,
    size.room(width, side_by_side),
  );
  let content = row![
    icons::glyph_px(glyph, size.icon),
    text(label)
      .size(size.text)
      .font(fonts::SEMIBOLD)
      .wrapping(Wrapping::None),
  ]
  .spacing(size.gap)
  .align_y(Vertical::Center);
  let message = Message::Navigate(screen);
  let widget = button(container(content).center_y(Fill).clip(true))
    .padding([0.0, size.padding])
    .width(Fill)
    .height(sb::NAV_HEIGHT)
    .style(move |_, status| {
      let background = if current {
        Some(c.secondary_container)
      } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(c.highest)
      } else {
        None
      };
      button::Style {
        background: background.map(Background::Color),
        text_color: if current { c.on_surface } else { c.variant },
        border: border::rounded(sb::NAV_RADIUS),
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  named(
    id,
    focusable(widget)
      .on_activate(Some(message))
      .radius(sb::NAV_RADIUS),
  )
}

/// "Home" and "Explore", side by side in a low window.
fn navigation(app: &App, c: Roles, width: f32) -> Element<'_, Message> {
  let window = app.window.layout_size().unwrap_or(DEFAULT_WINDOW);
  let short = window.height < sb::BANNER_SHORT_WINDOW;
  let lines =
    [Screen::Home, Screen::Explore].map(|screen| nav_line(app, c, screen, (width, short)));
  if short {
    Row::from_iter(lines).spacing(sb::NAV_SPACING).into()
  } else {
    Column::from_iter(lines).spacing(sb::NAV_SPACING).into()
  }
}

/// Identifier of the scrolling feed: switching tab scrolls it back to the top.
pub const FEED_ID: &str = "sidebar-library-feed";

/// `.sb-horiz-tab` tab: background on hover and when active, 32 x 3 px underline under the active one.
fn tab<'a>(
  app: &App,
  c: Roles,
  value: SidebarTab,
  label: String,
  padding_x: f32,
) -> Element<'a, Message> {
  let active = app.ui.sidebar_tab == value;
  let label = text(label)
    .size(sb::TAB_TEXT)
    .shaping(Shaping::Advanced)
    .font(if active {
      fonts::SEMIBOLD
    } else {
      fonts::MEDIUM
    })
    .wrapping(Wrapping::None);
  let underline: Element<'_, Message> = if active {
    container(space())
      .width(sb::TAB_UNDERLINE_WIDTH)
      .height(sb::TAB_UNDERLINE_HEIGHT)
      .style(move |_| {
        container::Style::default()
          .background(c.on_surface)
          .border(border::Border::default().rounded(border::top(sb::TAB_UNDERLINE_HEIGHT)))
      })
      .into()
  } else {
    space().into()
  };
  // The stack takes the width of its first layer (the label, `Shrink`): the tab follows its text.
  let body = stack![
    container(label).center_y(Fill),
    container(underline)
      .width(Fill)
      .height(Fill)
      .align_x(Horizontal::Center)
      .align_y(Vertical::Bottom)
  ]
  .height(Fill);
  let message = ui(UiMessage::SidebarTab(value));
  focusable(
    button(body)
      .padding([0.0, padding_x])
      .height(sb::TAB_HEIGHT)
      .style(move |_, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
          background: if active {
            Some(Background::Color(faded(c.on_surface, sb::TAB_ACTIVE_SHARE)))
          } else if hovered {
            Some(Background::Color(faded(c.on_surface, sb::TAB_HOVER_SHARE)))
          } else {
            None
          },
          text_color: if active || hovered {
            c.on_surface
          } else {
            c.variant
          },
          border: border::Border::default().rounded(border::top(sb::TAB_RADIUS)),
          ..button::Style::default()
        }
      })
      .on_press(message.clone()),
  )
  .on_activate(Some(message))
  .radius(sb::TAB_RADIUS)
  .into()
}

const TABS: [SidebarTab; 2] = [SidebarTab::Playlists, SidebarTab::Albums];

/// Room left to the labels and their padding in the bar of width `width`.
fn tabs_room(width: f32) -> f32 {
  width - 2.0 * z(12.0) - 2.0 * sb::TABS_PADDING_X - 2.0 * sb::TABS_GAP
}

/// Horizontal padding of the tabs: `TAB_PADDING_X`, reduced when the labels (`texts`: sum of the
/// widths in the active weight) leave less room in the bar of width `width`.
fn tabs_padding_x(texts: f32, width: f32) -> f32 {
  ((tabs_room(width) - texts) / (2.0 * TABS.len() as f32)).clamp(0.0, sb::TAB_PADDING_X)
}

/// Width above which a label is cut so that labels of widths `widths` hold in `room`: the longest
/// is cut first, down to the next one, then both together. Infinite when they all hold.
fn label_cap(mut widths: [f32; 2], mut room: f32) -> f32 {
  widths.sort_by(f32::total_cmp);
  for (at, width) in widths.into_iter().enumerate() {
    let share = room / (widths.len() - at) as f32;
    if width > share {
      return share;
    }
    room -= width;
  }
  f32::INFINITY
}

/// Labels and horizontal padding of the tabs: once the padding is gone, the labels are cut with "…".
fn fit_tabs(labels: [String; 2], width: f32) -> ([String; 2], f32) {
  let measure = |label: &String| text_width(label, sb::TAB_TEXT, fonts::SEMIBOLD);
  let widths = labels.each_ref().map(measure);
  let cap = label_cap(widths, tabs_room(width));
  let labels = labels.map(|label| ellipsize(&label, sb::TAB_TEXT, fonts::SEMIBOLD, cap));
  let texts = labels.iter().map(measure).sum();
  (labels, tabs_padding_x(texts, width))
}

fn rule<'a>(color: Color) -> Element<'a, Message> {
  container(space())
    .width(Fill)
    .height(1)
    .style(move |_| container::Style::default().background(color))
    .into()
}

/// Dimensions of a row.
#[derive(Clone, Copy)]
struct Dim {
  cover: f32,
  cover_radius: f32,
  padding_y: f32,
  gap: f32,
  title: f32,
  sub: f32,
}

impl Dim {
  const NORMAL: Self = Self {
    cover: sb::COVER,
    cover_radius: sb::COVER_RADIUS,
    padding_y: sb::ROW_PADDING_Y,
    gap: sb::ROW_GAP,
    title: sb::TITLE_TEXT,
    sub: sb::SUB_TEXT,
  };
}

/// 60 px cover (`.sb-lib-cover`): image, or `surface-container-high` background and icon.
fn art<'a>(
  app: &App,
  c: Roles,
  dim: Dim,
  url: Option<&str>,
  fallback: Option<&'static str>,
) -> Element<'a, Message> {
  if let Some(handle) = url.and_then(|url| app.images.get(&ImageKey::new(url, SIZE_ROW))) {
    return image(handle.clone())
      .width(dim.cover)
      .height(dim.cover)
      .content_fit(ContentFit::Cover)
      .border_radius(dim.cover_radius)
      .into();
  }
  let glyph: Element<'a, Message> = match (url, fallback) {
    (None, Some(glyph)) => icons::glyph_px(glyph, sb::COVER_ICON),
    _ => space().into(),
  };
  tile(dim, glyph, c.on_surface, Background::Color(c.high))
}

fn tile<'a>(
  dim: Dim,
  content: Element<'a, Message>,
  color: Color,
  background: Background,
) -> Element<'a, Message> {
  container(content)
    .center(dim.cover)
    .style(move |_| container::Style {
      background: Some(background),
      text_color: Some(color),
      border: border::rounded(dim.cover_radius),
      ..container::Style::default()
    })
    .into()
}

/// Gradient of the "Liked songs" heart (`app.js:27322`), reused by the default poster of the liked tracks page.
pub(super) fn liked_background(primary: Color) -> Background {
  let end = mix(primary, Color::WHITE, sb::LIKED_END_SHARE);
  let linear = gradient::Linear::new(css_angle(135.0))
    .add_stop(0.0, primary)
    .add_stop(1.0, end);
  Background::Gradient(Gradient::Linear(linear))
}

/// "Liked songs" cover: the chosen image if it is loaded, otherwise the heart on the gradient.
fn liked_art<'a>(app: &App, c: Roles) -> Element<'a, Message> {
  let custom = app.data.liked_custom_cover();
  if custom.is_some_and(|url| app.images.get(&ImageKey::new(url, SIZE_ROW)).is_some()) {
    return art(app, c, Dim::NORMAL, custom, None);
  }
  tile(
    Dim::NORMAL,
    icons::glyph_px(icons::LIKED_HEART, sb::COVER_ICON_LARGE),
    c.on_primary,
    liked_background(c.primary),
  )
}

fn local_art<'a>(c: Roles) -> Element<'a, Message> {
  tile(
    Dim::NORMAL,
    icons::glyph_px(icons::SB_FOLDER, sb::COVER_ICON_LARGE),
    c.primary,
    Background::Color(mix(c.primary, c.highest, sb::LOCAL_SHARE)),
  )
}

/// Text line clipped by "…" at the column width (`text-overflow: ellipsis`).
fn line<'a>(
  content: String,
  size: f32,
  line_height: f32,
  font: Font,
  color: Color,
) -> Element<'a, Message> {
  responsive(move |bounds| {
    text(ellipsize(&content, size, font, bounds.width))
      .size(size)
      .font(font)
      .line_height(LineHeight::Relative(line_height))
      .color(color)
      .wrapping(Wrapping::None)
      .into()
  })
  .width(Fill)
  .height(size * line_height)
  .into()
}

/// `.sb-lib-sub`: detail line, preceded by the pin for pinned entries. With the pin
/// the detail is a child of the flex container: it is cut by the column, without "…".
fn sub<'a>(c: Roles, dim: Dim, value: String, pinned: bool) -> Element<'a, Message> {
  if !pinned {
    return line(value, dim.sub, sb::SUB_LINE, fonts::UI, c.variant);
  }
  let pin = container(icons::glyph_px(icons::PIN, sb::PIN_ICON))
    .style(move |_| container::Style::default().color(c.primary));
  let detail = text(value)
    .size(dim.sub)
    .line_height(LineHeight::Relative(sb::SUB_LINE))
    .color(c.variant)
    .wrapping(Wrapping::None);
  row![pin, detail]
    .spacing(sb::SUB_GAP)
    .align_y(Vertical::Center)
    .into()
}

/// `.sb-lib-row-action`: 28 px round button, invisible except on row hover but keeping its space.
fn action_slot<'a>(
  app: &App,
  c: Roles,
  row_hovered: bool,
  message: Message,
) -> Element<'a, Message> {
  if !row_hovered {
    return space().width(sb::ACTION).height(sb::ACTION).into();
  }
  let entry = button(container(icons::glyph_px(icons::CLOSE, sb::ACTION_ICON)).center(Fill))
    .padding(0)
    .width(sb::ACTION)
    .height(sb::ACTION)
    .style(move |theme, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      outlined(
        theme,
        status,
        button::Style {
          background: hovered.then_some(Background::Color(c.highest)),
          text_color: if hovered { c.on_surface } else { c.variant },
          border: border::rounded(999.0),
          ..button::Style::default()
        },
      )
    })
    .on_press(message);
  tip(entry.into(), app.i18n.t("Remove"))
}

/// Content of a `.sb-lib-row` row.
struct Entry<'a> {
  cover: Element<'a, Message>,
  title: String,
  detail: Element<'a, Message>,
  active: bool,
  playing: bool,
  open: Message,
  /// Cross button (`onAction`): removes the pin.
  action: Option<Message>,
  context: Option<Box<dyn Fn(Point) -> Message + 'a>>,
  filing: Filing,
}

/// What only the rows of folders and of their playlists have.
#[derive(Default)]
struct Filing {
  /// Glyph at the end of a folder row: open or closed.
  chevron: Option<&'static str>,
  /// Message of a left press, which can start a drag.
  press: Option<Message>,
  /// Folder a release would file the dragged playlist in.
  target: bool,
  /// Row being dragged.
  grabbed: bool,
}

/// `.sb-lib-row`: 76 px, radius 16, active in `secondary-container`, hover at 8 %. `index` is the rank
/// of the row in the feed, used to find the one under the pointer; `rank` is its `--i` (`app.js:27452`): the rank among the
/// rows alone, without the section labels, which sets the offset of `sbRowFadeIn`.
fn lib_row<'a>(
  app: &App,
  c: Roles,
  dim: Dim,
  index: usize,
  rank: usize,
  entry: Entry<'a>,
) -> Element<'a, Message> {
  let hovered = app.ui.sidebar_hover == Some(index);
  let title = line(
    entry.title,
    dim.title,
    sb::TITLE_LINE,
    fonts::SEMIBOLD,
    if entry.playing {
      c.primary
    } else {
      c.on_surface
    },
  );
  let info = column![title, entry.detail]
    .spacing(sb::INFO_GAP)
    .width(Fill)
    .clip(true);
  let mut content = Row::new()
    .push(entry.cover)
    .push(info)
    .spacing(dim.gap)
    .align_y(Vertical::Center);
  if let Some(message) = entry.action {
    content = content.push(action_slot(app, c, hovered, message));
  }
  if let Some(glyph) = entry.filing.chevron {
    content = content.push(
      container(icons::glyph_px(glyph, sb::CHEVRON))
        .style(move |_| container::Style::default().color(c.variant)),
    );
  }
  let active = entry.active;
  let Filing {
    press,
    target,
    grabbed,
    ..
  } = entry.filing;
  let dragging = app
    .ui
    .playlist_drag
    .as_ref()
    .is_some_and(PlaylistDrag::active);
  // Without its action a button leaves the cursor to the `mouse_area`. The grabbed row keeps it: its release
  // must reach it, or it would stay pressed.
  let clickable = !dragging || grabbed;
  let body = button(content)
    .padding(Padding {
      top: dim.padding_y,
      right: sb::ROW_PADDING_X,
      bottom: dim.padding_y,
      left: sb::ROW_PADDING_X,
    })
    .width(Fill)
    .style(move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: if active {
          Some(Background::Color(c.secondary_container))
        } else if hovered {
          Some(Background::Color(faded(c.on_surface, sb::ROW_HOVER_SHARE)))
        } else {
          None
        },
        text_color: c.on_surface,
        border: if target {
          border::rounded(sb::ROW_RADIUS)
            .width(sb::DROP_RING)
            .color(c.primary)
        } else {
          border::rounded(sb::ROW_RADIUS)
        },
        ..button::Style::default()
      }
    })
    .on_press_maybe(clickable.then(|| entry.open.clone()));
  let mut area = mouse_area(body)
    .on_enter(ui(UiMessage::SidebarRowEntered(index)))
    .on_exit(ui(UiMessage::SidebarRowLeft(index)));
  if dragging {
    area = area.interaction(mouse::Interaction::Grabbing);
  }
  let focus = focusable(area)
    .notify_press(press)
    .on_activate(Some(entry.open))
    .radius(sb::ROW_RADIUS);
  let row: Element<'a, Message> = match entry.context {
    Some(context) => focus.on_context(context).into(),
    None => focus.into(),
  };
  // `sbRowFadeIn`: the fade renders through a veil of the bar background, which carries neither image nor glow.
  let sidebar_bg = app.theme.theme.extended_palette().background.weaker.color;
  let pose = if grabbed {
    Some(ViewPose {
      opacity: sb::GRABBED_OPACITY,
      offset_y: 0.0,
      scale: 1.0,
    })
  } else {
    app.entry_motion.sidebar_pose(rank, app.now)
  };
  view_transition(row, pose, (!app.immersive_active()).then_some(sidebar_bg))
    .centered()
    .spill(sb::ENTER_OFFSET)
    .into()
}

/// `.sb-lib-section-label`, or a discreet link to a screen when `target` is given.
fn section_label<'a>(c: Roles, label: String, target: Option<Screen>) -> Element<'a, Message> {
  let content = text(label.to_uppercase())
    .size(sb::LABEL_TEXT)
    .font(fonts::BOLD)
    .wrapping(Wrapping::None);
  let padding = Padding {
    top: sb::LABEL_PADDING_TOP,
    right: sb::LABEL_PADDING_X,
    bottom: sb::LABEL_PADDING_BOTTOM,
    left: sb::LABEL_PADDING_X,
  };
  let Some(screen) = target else {
    return container(content.color(c.outline)).padding(padding).into();
  };
  let message = Message::Navigate(screen);
  focusable(
    button(content)
      .padding(padding)
      .style(move |_, status| button::Style {
        text_color: if matches!(status, button::Status::Hovered | button::Status::Pressed) {
          c.on_surface
        } else {
          c.outline
        },
        ..button::Style::default()
      })
      .on_press(message.clone()),
  )
  .on_activate(Some(message))
  .radius(tokens::radius::S)
  .into()
}

/// Discreet access to a screen that Riff no longer shows in this layout (`nav-item` hidden).
fn screen_link<'a>(app: &App, c: Roles, screen: Screen) -> Element<'a, Message> {
  let title = if screen == Screen::Liked {
    app.liked_title()
  } else {
    app.i18n.t(screen.title_key())
  };
  section_label(c, title, Some(screen))
}

/// Feed `.empty-hint`: centered text, `outline` color.
fn empty_hint<'a>(c: Roles, label: String) -> Element<'a, Message> {
  container(
    text(label)
      .size(sb::HINT_TEXT)
      .color(c.outline)
      .width(Fill)
      .align_x(Horizontal::Center),
  )
  .padding([sb::HINT_PADDING_Y, sb::HINT_PADDING_X])
  .into()
}

/// Track card (`makeTrackCard`): a click plays the track alone. `list` designates the row for the menu
/// context, `action` the cross that appears on hover.
fn track_row<'a>(
  app: &App,
  c: Roles,
  (dim, index, rank): (Dim, usize, usize),
  track: &Track,
  pinned: bool,
  list: Option<(ListId, usize)>,
  action: Option<Message>,
) -> Element<'a, Message> {
  let playing = app
    .player
    .current
    .as_ref()
    .is_some_and(|current| current.is_same(track, &app.data.platform));
  let artist = track.artist_text();
  let artist = app
    .i18n
    .name(if artist.is_empty() {
      "Unknown artist"
    } else {
      &artist
    })
    .to_string();
  let context = list.map(|(list, at)| -> Box<dyn Fn(Point) -> Message + 'a> {
    Box::new(move |position| ui(UiMessage::RowMenu(list, at, position)))
  });
  lib_row(
    app,
    c,
    dim,
    index,
    rank,
    Entry {
      cover: art(
        app,
        c,
        dim,
        app.cover_of(track).as_deref(),
        Some(icons::MUSIC_NOTE),
      ),
      title: app.i18n.name(track.title_text()).to_string(),
      detail: sub(c, dim, artist, pinned),
      active: false,
      playing,
      open: ui(UiMessage::SidebarPlayTrack(Box::new(track.clone()))),
      action,
      context,
      filing: Filing::default(),
    },
  )
}

fn playlists_feed<'a>(app: &'a App, c: Roles, rows: &mut Vec<Element<'a, Message>>) {
  // The link to the screen is not ranked: `--i` counts the rows alone.
  let mut links = 0;
  let target = drop_folder(app).flatten();
  for side in side_rows(app) {
    let place = (rows.len(), rows.len() - links);
    rows.push(match side {
      SideRow::Liked => liked_row(app, c, place),
      SideRow::Pinned(at) => {
        let track = &app.data.sidebar_pinned_tracks[at];
        let unpin = ui(UiMessage::Track(
          Box::new(track.clone()),
          TrackCommand::PinToSidebar,
        ));
        track_row(
          app,
          c,
          (Dim::NORMAL, place.0, place.1),
          track,
          true,
          Some((ListId::Pinned, at)),
          Some(unpin),
        )
      }
      SideRow::Link(screen) => {
        links += 1;
        // A row like another for a drop.
        mouse_area(container(screen_link(app, c, screen)).width(Fill))
          .on_enter(ui(UiMessage::SidebarRowEntered(place.0)))
          .on_exit(ui(UiMessage::SidebarRowLeft(place.0)))
          .into()
      }
      SideRow::Folder(at) => {
        let folder = &app.data.sidebar_folders[at];
        folder_row(app, c, place, folder, target == Some(at))
      }
      SideRow::Playlist { at, folder } => {
        let row = playlist_row(app, c, place, &app.data.playlists[at]);
        if folder.is_some() {
          container(row)
            .padding(Padding {
              left: sb::FOLDER_INDENT,
              ..Padding::ZERO
            })
            .into()
        } else {
          row
        }
      }
    });
  }
}

fn liked_row<'a>(app: &'a App, c: Roles, (index, rank): (usize, usize)) -> Element<'a, Message> {
  lib_row(
    app,
    c,
    Dim::NORMAL,
    index,
    rank,
    Entry {
      cover: liked_art(app, c),
      title: app.liked_title(),
      detail: sub(
        c,
        Dim::NORMAL,
        app
          .i18n
          .count(app.data.favorites.len(), "1 song", "{count} songs"),
        true,
      ),
      active: app.screen == Screen::Liked,
      playing: false,
      open: Message::Navigate(Screen::Liked),
      action: None,
      context: Some(Box::new(list_context(ListRef::Liked))),
      filing: Filing::default(),
    },
  )
}

/// Playlist open on screen.
fn shown_playlist(app: &App) -> Option<&str> {
  (app.screen == Screen::PlaylistDetail)
    .then_some(app.ui.playlist_id.as_deref())
    .flatten()
}

/// A folder: a click opens or closes it. Closed, it stands for the playlist open on screen.
fn folder_row<'a>(
  app: &App,
  c: Roles,
  (index, rank): (usize, usize),
  folder: &SidebarFolder,
  target: bool,
) -> Element<'a, Message> {
  let holds_shown =
    shown_playlist(app).is_some_and(|shown| folder.playlists.iter().any(|id| id == shown));
  let id = folder.id.clone();
  let context = folder.id.clone();
  lib_row(
    app,
    c,
    Dim::NORMAL,
    index,
    rank,
    Entry {
      cover: tile(
        Dim::NORMAL,
        icons::glyph_px(icons::SB_FOLDER, sb::COVER_ICON_LARGE),
        c.on_surface,
        Background::Color(c.high),
      ),
      title: folder_label(app, folder),
      detail: sub(
        c,
        Dim::NORMAL,
        app
          .i18n
          .count(folder.playlists.len(), "1 playlist", "{count} playlists"),
        false,
      ),
      active: !folder.open && holds_shown,
      playing: false,
      open: ui(UiMessage::Folder(FolderMessage::Toggle(id))),
      action: None,
      context: Some(Box::new(move |position| {
        ui(UiMessage::Folder(FolderMessage::Menu(
          context.clone(),
          position,
        )))
      })),
      filing: Filing {
        chevron: Some(if folder.open {
          icons::PL_CHEVRON_UP
        } else {
          icons::PL_CHEVRON_DOWN
        }),
        target,
        ..Filing::default()
      },
    },
  )
}

fn playlist_row<'a>(
  app: &'a App,
  c: Roles,
  (index, rank): (usize, usize),
  playlist: &'a Playlist,
) -> Element<'a, Message> {
  // `side_rows` only lists playlists with an id.
  let id = playlist.id.clone().unwrap_or_default();
  lib_row(
    app,
    c,
    Dim::NORMAL,
    index,
    rank,
    Entry {
      cover: art(
        app,
        c,
        Dim::NORMAL,
        playlist_cover_url(playlist).as_deref(),
        None,
      ),
      title: app
        .i18n
        .name(playlist.name.as_deref().unwrap_or("Untitled"))
        .to_string(),
      detail: sub(
        c,
        Dim::NORMAL,
        app
          .i18n
          .count(playlist.tracks.len(), "1 track", "{count} tracks"),
        false,
      ),
      active: shown_playlist(app) == Some(id.as_str()),
      playing: false,
      open: ui(UiMessage::OpenPlaylist(id.clone())),
      action: None,
      filing: Filing {
        press: Some(ui(UiMessage::Folder(FolderMessage::Press(id.clone())))),
        grabbed: app
          .ui
          .playlist_drag
          .as_ref()
          .is_some_and(|drag| drag.active() && drag.id == id),
        ..Filing::default()
      },
      context: Some(Box::new(list_context(ListRef::Playlist(id)))),
    },
  )
}

fn albums_feed<'a>(app: &'a App, c: Roles, rows: &mut Vec<Element<'a, Message>>) {
  rows.push(lib_row(
    app,
    c,
    Dim::NORMAL,
    rows.len(),
    rows.len(),
    Entry {
      cover: local_art(c),
      title: app.i18n.t("My files"),
      detail: sub(
        c,
        Dim::NORMAL,
        app
          .i18n
          .count(app.data.local_files.len(), "1 file", "{count} files"),
        false,
      ),
      active: app.screen == Screen::Library,
      playing: false,
      open: Message::Navigate(Screen::Library),
      action: None,
      context: None,
      filing: Filing::default(),
    },
  ));
  if app.data.saved_albums.is_empty() {
    rows.push(empty_hint(c, app.i18n.t("No saved albums yet")));
  }
  for (at, album) in app.data.saved_albums.iter().enumerate() {
    rows.push(lib_row(
      app,
      c,
      Dim::NORMAL,
      rows.len(),
      rows.len(),
      Entry {
        cover: art(
          app,
          c,
          Dim::NORMAL,
          album.cover.as_deref(),
          Some(icons::ALBUM),
        ),
        title: app
          .i18n
          .name(album.title.as_deref().unwrap_or("Album"))
          .to_string(),
        detail: sub(
          c,
          Dim::NORMAL,
          app
            .i18n
            .name(album.artist.as_deref().unwrap_or_default())
            .to_string(),
          false,
        ),
        active: false,
        playing: false,
        open: ui(UiMessage::OpenSavedAlbum(at)),
        action: None,
        context: Some(Box::new(list_context(ListRef::Album(Box::new(
          album.clone(),
        ))))),
        filing: Filing::default(),
      },
    ));
  }
  rows.push(screen_link(app, c, Screen::Albums));
}

/// `.fade-top`: the top mask only exists if the feed has scrolled more than 6 px (`app.js:27454`).
fn fade_top_visible(offset: f32) -> bool {
  offset > sb::FADE_TOP_SCROLL
}

/// Mask of `#sidebar-library-feed`: gradient from the bar background toward transparency.
fn fade<'a>(background: Color, top: bool) -> Element<'a, Message> {
  let clear = Color {
    a: 0.0,
    ..background
  };
  // `to-bottom` : 180deg.
  let linear = gradient::Linear::new(css_angle(180.0));
  let linear = if top {
    linear.add_stop(0.0, background).add_stop(1.0, clear)
  } else {
    linear.add_stop(0.0, clear).add_stop(1.0, background)
  };
  let band = container(space())
    .width(Fill)
    .height(if top { sb::FADE_TOP } else { sb::FADE_BOTTOM })
    .style(move |_| container::Style::default().background(Gradient::Linear(linear)));
  container(band)
    .width(Fill)
    .height(Fill)
    .align_y(if top { Vertical::Top } else { Vertical::Bottom })
    .into()
}

/// `.sidebar-library-feed`: scrolling column with no bar, spacing 6, margins 6 2 14 2, fade at the bottom.
fn feed(app: &App, c: Roles) -> Element<'_, Message> {
  let mut rows: Vec<Element<'_, Message>> = Vec::new();
  match app.ui.sidebar_tab {
    SidebarTab::Playlists => playlists_feed(app, c, &mut rows),
    SidebarTab::Albums => albums_feed(app, c, &mut rows),
  }
  let list = scrollable(
    Column::with_children(rows)
      .spacing(sb::FEED_GAP)
      .width(Fill)
      .padding(Padding {
        top: sb::FEED_PADDING_TOP,
        right: sb::FEED_PADDING_X,
        bottom: sb::FEED_PADDING_BOTTOM,
        left: sb::FEED_PADDING_X,
      }),
  )
  .id(FEED_ID)
  .direction(Direction::Vertical(
    Scrollbar::new().width(0).scroller_width(0),
  ))
  .on_scroll(|viewport| ui(UiMessage::SidebarFeedScrolled(viewport.absolute_offset().y)))
  .height(Fill);
  if app.immersive_active() {
    return list.height(Fill).into();
  }
  let background = app.theme.theme.extended_palette().background.weaker.color;
  let mut layers = stack![list, fade(background, false)];
  if fade_top_visible(app.ui.sidebar_scroll) {
    layers = layers.push(fade(background, true));
  }
  layers.height(Fill).into()
}

/// `.sb-bottom-icon-btn`: 40 px, radius 12; the active screen turns into a `primary` pill.
fn bottom_button<'a>(
  app: &App,
  c: Roles,
  glyph: &'static str,
  id: &'static str,
  label: &str,
  message: Message,
  active: bool,
) -> Element<'a, Message> {
  let entry = button(container(icons::glyph_px(glyph, 22.0)).center(Fill))
    .padding(0)
    .width(Fill)
    .height(z(40.0))
    .style(move |theme, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      let style = if active {
        button::Style {
          background: Some(Background::Color(c.primary)),
          text_color: c.on_primary,
          border: border::rounded(9999.0),
          ..button::Style::default()
        }
      } else {
        button::Style {
          background: hovered.then(|| Background::Color(faded(c.on_surface, 0.10))),
          text_color: if hovered { c.on_surface } else { c.variant },
          border: border::rounded(z(12.0)),
          ..button::Style::default()
        }
      };
      outlined(theme, status, style)
    })
    .on_press(message.clone());
  tip(
    named(
      id,
      focusable(entry).on_activate(Some(message)).radius(z(12.0)),
    ),
    app.i18n.t(label),
  )
}

/// `.sb-bottom-icon-bar`: settings, audio settings, new playlist, under a thin line.
fn bottom_bar(app: &App, c: Roles) -> Element<'_, Message> {
  let buttons = row![
    bottom_button(
      app,
      c,
      icons::SETTINGS,
      "sidebar-settings",
      "Settings",
      Message::Navigate(Screen::Settings),
      app.screen == Screen::Settings,
    ),
    bottom_button(
      app,
      c,
      icons::DISCOVER_TUNE,
      "sidebar-audio-presets",
      "Audio presets",
      super::chrome::presets_message(),
      false,
    ),
    bottom_button(
      app,
      c,
      icons::PLAYLIST_ADD,
      "sidebar-new-playlist",
      "Create playlist",
      ui(UiMessage::NewPlaylist),
      false,
    ),
  ]
  .spacing(z(6.0))
  .align_y(Vertical::Center)
  .padding(Padding {
    top: z(4.0),
    right: z(6.0),
    bottom: z(4.0),
    left: z(6.0),
  })
  .height(z(44.0) - 1.0);
  column![rule(faded(c.outline_variant, 0.35)), buttons].into()
}

/// Expanded sidebar, `width` in screen pixels.
pub fn expanded(app: &App, width: f32) -> Element<'_, Message> {
  let c = Roles::of(app);
  let (labels, padding_x) = fit_tabs(TABS.map(|value| app.i18n.t(tab_title(value))), width);
  let tabs = column![
    row(
      TABS
        .into_iter()
        .zip(labels)
        .map(|(value, label)| tab(app, c, value, label, padding_x))
    )
    .spacing(sb::TABS_GAP)
    .padding(Padding {
      top: sb::TABS_PADDING_TOP,
      right: sb::TABS_PADDING_X,
      bottom: 0.0,
      left: sb::TABS_PADDING_X,
    }),
    rule(faded(c.outline_variant, sb::TABS_RULE_SHARE))
  ];
  let library = column![tabs, feed(app, c), bottom_bar(app, c)]
    .spacing(z(8.0))
    .height(Fill);
  let immersive = app.immersive_active();
  let panel_alpha = app.immersive_panel_alpha();
  container(
    column![
      container(navigation(app, c, width)).padding(Padding {
        bottom: z(4.0),
        ..Padding::ZERO
      }),
      container(library).height(Fill).padding(Padding {
        top: z(2.0),
        ..Padding::ZERO
      })
    ]
    .spacing(z(8.0))
    .height(Fill),
  )
  .padding(Padding {
    top: z(12.0),
    right: sb::PADDING_X,
    bottom: z(10.0),
    left: sb::PADDING_X,
  })
  .width(width)
  .height(Fill)
  .style(move |theme: &Theme| {
    let bg = theme.extended_palette().background.weaker.color;
    if immersive {
      container::Style::default()
        .background(Color {
          a: panel_alpha,
          ..bg
        })
        .border(border::Border {
          color: Color {
            a: 0.08,
            ..c.on_surface
          },
          width: 1.0,
          ..border::Border::default()
        })
    } else {
      container::Style::default().background(bg)
    }
  })
  .into()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::I18n;
  use crate::settings::NativeSettings;
  use crate::user_data::Playlist;
  use crate::window::PersistedWindowState;

  #[test]
  fn home_and_explore_fit_the_narrowest_bar_in_french_and_german() {
    let width = z(crate::library::SIDEBAR_MIN_WIDTH);
    for names in [["Accueil", "Explorer"], ["Startseite", "Entdecken"]] {
      for side_by_side in [false, true] {
        let size = NavSize::of(side_by_side);
        for name in names {
          let taken = text_width(name, size.text, fonts::SEMIBOLD);
          let room = size.room(width, side_by_side);
          assert!(taken <= room, "{name} {side_by_side}: {taken} > {room}");
        }
      }
    }
  }

  /// Width taken by the three tabs, and the width the bar of width `width` leaves them.
  fn tabs_and_room(labels: &[String; 2], padding: f32, width: f32) -> (f32, f32) {
    let texts: f32 = labels
      .iter()
      .map(|label| text_width(label, sb::TAB_TEXT, fonts::SEMIBOLD))
      .sum();
    (
      texts + 2.0 * TABS.len() as f32 * padding + 2.0 * sb::TABS_GAP,
      width - 2.0 * z(12.0) - 2.0 * sb::TABS_PADDING_X,
    )
  }

  #[test]
  fn very_long_labels_are_cut_so_that_the_three_tabs_fit() {
    fonts::load_for_tests();
    let labels = [
      "Wiedergabelistensammlung der Woche",
      "Albumsammlungen und Zusammenstellungen",
    ]
    .map(String::from);
    let width = z(256.0);
    let (cut, padding) = fit_tabs(labels.clone(), width);
    let (total, room) = tabs_and_room(&cut, padding, width);
    assert!(total <= room + 0.01, "{cut:?}: {total} px for {room} px");
    // Only what the cut to a whole character leaves over.
    assert!(padding < sb::TAB_PADDING_X / 2.0, "{padding}");
    assert!(
      cut.iter().all(|label| label.ends_with('\u{2026}')),
      "{cut:?}"
    );
  }

  #[test]
  fn the_longest_tab_label_is_cut_first() {
    fonts::load_for_tests();
    let labels = ["The longest label a tab has ever had", "Albums"].map(String::from);
    let width = z(256.0);
    let (cut, padding) = fit_tabs(labels.clone(), width);
    let (total, room) = tabs_and_room(&cut, padding, width);
    assert!(total <= room + 0.01, "{cut:?}: {total} px for {room} px");
    assert!(cut[0].ends_with('\u{2026}'), "{cut:?}");
    assert_eq!(cut[1..], labels[1..]);
  }

  #[test]
  fn the_playlists_link_sits_between_the_pinned_titles_and_the_first_playlist() {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    app.data.sidebar_pinned_tracks = vec![Track {
      title: Some("Pinned song".into()),
      ..Track::default()
    }];
    app.data.playlists = vec![Playlist {
      id: Some("pl".into()),
      name: Some("Night road".into()),
      ..Playlist::default()
    }];
    let settings = iced::Settings {
      default_font: fonts::UI,
      fonts: fonts::bytes(),
      ..iced::Settings::default()
    };
    let mut sim = iced_test::Simulator::with_size(
      settings,
      iced::Size::new(390.0, 900.0),
      expanded(&app, 390.0),
    );
    let mut top = |label: &str| {
      let text = sim.find(label).expect("text of a row");
      iced_test::selector::Bounded::bounds(&text).y
    };
    let rows = ["Liked songs", "Pinned song", "PLAYLISTS", "Night road"].map(&mut top);
    assert!(rows.is_sorted_by(|above, below| above < below), "{rows:?}");
  }

  #[test]
  fn the_top_fade_starts_after_six_css_pixels() {
    assert!(!fade_top_visible(0.0));
    assert!(!fade_top_visible(sb::FADE_TOP_SCROLL));
    assert!(fade_top_visible(sb::FADE_TOP_SCROLL + 0.5));
  }

  #[test]
  fn the_tabs_fit_the_narrowest_sidebar_in_every_language() {
    let dir = std::path::Path::new("");
    for lang in ["en", "fr", "ru", "uk"] {
      let i18n = I18n::load(lang, dir);
      let texts: f32 = TABS
        .iter()
        .map(|&tab| text_width(&i18n.t(tab_title(tab)), sb::TAB_TEXT, fonts::SEMIBOLD))
        .sum();
      let padding = tabs_padding_x(texts, 256.0);
      let total = texts + 2.0 * TABS.len() as f32 * padding + 2.0 * sb::TABS_GAP;
      let available = 256.0 - 2.0 * z(12.0) - 2.0 * sb::TABS_PADDING_X;
      assert!(
        total <= available + 0.01,
        "{lang}: {total} px for {available} px"
      );
      assert!(padding > 0.0, "{lang}: no margin left around the labels");
    }
  }

  #[test]
  fn the_tab_padding_shrinks_only_when_the_labels_need_the_room() {
    assert!((tabs_padding_x(100.0, 390.0) - sb::TAB_PADDING_X).abs() < 1e-6);
    assert!(tabs_padding_x(190.0, 256.0) < sb::TAB_PADDING_X);
    assert!(tabs_padding_x(500.0, 256.0).abs() < 1e-6);
  }
}
