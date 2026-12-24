//! "Explore": the charts of a country, moods and genres, new albums and popular artists.
//!
//! Every part of the page has a set height: what is near the screen is known without laying it out, so only those
//! rows are built and ask for their pictures.

use super::common::action_pill;
use super::home::{self, Roles};
use super::right_panel::ellipsize;
use super::search::{AlbumCard, album_card, albums_strip, strip_window};
use super::settings::{Option_, Palette, dropdown};
use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::explore::{Charts, ExploreMessage, ExploreStrip, MoodGroup};
use crate::theme::tokens::home as metrics;
use crate::theme::tokens::search_results as card;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{ArtistHit, CardGrid, HomeRow, ListCommand, ListId, ListRef, UiMessage};
use crate::ui_ids::{named, named_key};
use crate::user_data::{SavedAlbum, Track};
use crate::widgets::focus::focusable;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::Wrapping;
use iced::widget::{
  Column, Row, button, column, container, keyed_column, responsive, row, scrollable, sensor, space,
  text,
};
use iced::{Background, Color, Element, Fill, Padding, Size, border};

pub const PAGE_ID: &str = "page-explore";

/// Title of a part, with the space under it.
pub(super) const HEAD: f32 = tokens::text::SECTION_TITLE * metrics::H2_LINE + metrics::H2_MARGIN;
/// A row of cards, without its title.
pub(super) const STRIP: f32 = card::ROW_PADDING_TOP + card::CARD_HEIGHT + card::ROW_PADDING_BOTTOM;
/// Margin built above and below the screen: one band of cards.
const BAND: f32 = HEAD + STRIP;
/// Title of the page and country list.
const HEADER: f32 = tokens::css(44.0);
/// A part that is loading or failed.
const STATE: f32 = tokens::css(96.0);
/// Offset of the first part under the top of the content.
const FIRST: f32 = metrics::MAIN_TOP + metrics::HOME_SIDE + HEADER + metrics::SECTION_GAP;
const TILE_MIN: f32 = tokens::css(180.0);
const TILE_HEIGHT: f32 = tokens::css(48.0);
const TILE_GAP: f32 = tokens::css(10.0);
const STRIPE: f32 = tokens::css(6.0);
const PICKER: f32 = tokens::css(236.0);

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

fn explore(message: ExploreMessage) -> Message {
  ui(UiMessage::Explore(message))
}

/// Size of the page: the one it was laid out at, else that of the window.
pub(super) fn page_size(app: &App) -> Size {
  app.ui.explore.size.map_or_else(
    || app.window.layout_size().unwrap_or(DEFAULT_WINDOW),
    |(width, height)| Size::new(width, height),
  )
}

/// Width left to the parts in a page of `width`.
pub(super) fn content_width(width: f32) -> f32 {
  (width - metrics::MAIN_LEFT - metrics::MAIN_RIGHT - 2.0 * metrics::HOME_SIDE - metrics::SCROLLBAR)
    .max(0.0)
}

/// Which parts, of these heights and from `first` on, are on a screen `view` high scrolled by `offset`, or one band
/// away from it.
pub(super) fn near(
  heights: impl Iterator<Item = f32>,
  first: f32,
  offset: f32,
  view: f32,
) -> Vec<bool> {
  let mut top = first;
  let spans: Vec<(f32, f32)> = heights
    .map(|height| {
      let span = (top, top + height);
      top += height + metrics::SECTION_GAP;
      span
    })
    .collect();
  // A page scrolled further than its end shows its end.
  let end = top + metrics::HOME_BOTTOM + metrics::MAIN_BOTTOM;
  let offset = offset.min((end - view).max(0.0));
  spans
    .into_iter()
    .map(|(top, bottom)| bottom > offset - BAND && top < offset + view + BAND)
    .collect()
}

/// The scrolled page both Explore and the page of a mood are.
pub(super) fn page<'a>(
  roles: Roles,
  id: &'static str,
  content: Column<'a, Message>,
) -> Element<'a, Message> {
  let content = container(content.width(Fill).padding(Padding {
    top: metrics::HOME_SIDE,
    right: metrics::HOME_SIDE,
    bottom: metrics::HOME_BOTTOM,
    left: metrics::HOME_SIDE,
  }))
  .padding(Padding {
    top: metrics::MAIN_TOP,
    right: metrics::MAIN_RIGHT,
    bottom: metrics::MAIN_BOTTOM,
    left: metrics::MAIN_LEFT,
  });
  scrollable(content)
    .id(id)
    .direction(Direction::Vertical(
      Scrollbar::new()
        .width(metrics::SCROLLBAR)
        .scroller_width(metrics::SCROLLBAR)
        .margin(0),
    ))
    .on_scroll(|viewport| explore(ExploreMessage::Scrolled(viewport.absolute_offset().y)))
    .style(move |_, status| home::page_scroll_style(roles, status))
    .width(Fill)
    .height(Fill)
    .into()
}

/// Reports the size of a page, and gives each opening widget states of its own: it starts at its top, its rows of
/// cards at their start.
pub(super) fn opened<'a>(app: &App, page: Element<'a, Message>) -> Element<'a, Message> {
  let resized = |size: Size| {
    explore(ExploreMessage::Resized {
      width: size.width,
      height: size.height,
    })
  };
  let page = sensor(page).on_show(resized).on_resize(resized);
  // In iced 0.14 a keyed column of one child keeps its states across a change of key: two wrappers take turns.
  let run = app.ui.explore.view_run;
  if run.is_multiple_of(2) {
    column![page].width(Fill).height(Fill).into()
  } else {
    keyed_column([(run, page.into())])
      .width(Fill)
      .height(Fill)
      .into()
  }
}

/// A part of the page.
#[derive(Clone, Copy)]
enum Part<'a> {
  Trending,
  Charts(&'a Charts),
  Moods(usize, &'a MoodGroup),
  Albums(&'a [SavedAlbum]),
  Artists(&'a [ArtistHit]),
  Loading(&'static str),
  Failed(&'static str, &'a str),
}

fn tile_columns(width: f32) -> usize {
  (((width + TILE_GAP) / (TILE_MIN + TILE_GAP)).floor() as usize).max(1)
}

/// The parts of the page in their order, each with its height, for a content `width` wide.
fn parts(app: &App, width: f32) -> Vec<(Part<'_>, f32)> {
  let state = &app.ui.explore;
  let trending = &app.ui.home.trending;
  let mut parts = Vec::new();
  let rows = home::SONG_ROWS as f32;
  if !trending.is_empty() {
    parts.push((
      Part::Trending,
      HEAD + rows * home::SONG_PITCH - home::SONG_SPACING,
    ));
  }
  match (&state.charts.data, &state.charts.error) {
    (Some(charts), _) if !charts.playlists.is_empty() => {
      parts.push((Part::Charts(charts), HEAD + STRIP));
    }
    (Some(_), _) => {}
    (None, error) => {
      let title = if trending.is_empty() {
        "Trending"
      } else {
        "Charts"
      };
      let part = error
        .as_deref()
        .map_or(Part::Loading(title), |error| Part::Failed(title, error));
      parts.push((part, HEAD + STATE));
    }
  }
  match (&state.moods.data, &state.moods.error) {
    (Some(groups), _) => {
      let columns = tile_columns(width);
      parts.extend(groups.iter().enumerate().map(|(index, group)| {
        let rows = group.tiles.len().div_ceil(columns) as f32;
        let height = rows * (TILE_HEIGHT + TILE_GAP) - TILE_GAP;
        (Part::Moods(index, group), HEAD + height.max(0.0))
      }));
    }
    (None, error) => {
      let title = "Moods & moments";
      let part = error
        .as_deref()
        .map_or(Part::Loading(title), |error| Part::Failed(title, error));
      parts.push((part, HEAD + STATE));
    }
  }
  match (&state.albums.data, &state.albums.error) {
    (Some(albums), _) if albums.is_empty() => {}
    (Some(albums), _) => parts.push((Part::Albums(albums), HEAD + STRIP)),
    (None, error) => {
      let title = "New albums";
      let part = error
        .as_deref()
        .map_or(Part::Loading(title), |error| Part::Failed(title, error));
      parts.push((part, HEAD + STATE));
    }
  }
  if let Some(charts) = &state.charts.data
    && !charts.artists.is_empty()
  {
    parts.push((Part::Artists(&charts.artists), HEAD + STRIP));
  }
  parts
}

/// The parts with whether they are near the screen.
fn laid_out(app: &App, size: Size) -> Vec<(Part<'_>, f32, bool)> {
  let parts = parts(app, content_width(size.width));
  let heights = parts.iter().map(|(_, height)| *height);
  let near = near(heights, FIRST, app.ui.explore.offset, size.height);
  parts
    .into_iter()
    .zip(near)
    .map(|((part, height), near)| (part, height, near))
    .collect()
}

/// Columns of the chart near the screen.
fn chart_window(app: &App, width: f32) -> std::ops::Range<usize> {
  let pitch = home::SONG_COLUMN + metrics::CARD_GAP;
  let offset = HomeRow::Chart
    .index()
    .map_or(0.0, |slot| app.ui.home.scroll[slot]);
  let first = (offset.max(0.0) / pitch).floor() as usize;
  let last = ((offset.max(0.0) + width) / pitch).ceil() as usize;
  first.saturating_sub(1)..last + 1
}

/// Pictures near the screen: of the cards, then of the songs.
#[must_use]
pub fn cover_urls(app: &App) -> (Vec<String>, Vec<String>) {
  let size = page_size(app);
  let width = content_width(size.width);
  let (mut cards, mut songs) = (Vec::new(), Vec::new());
  let strip = |count: usize, strip: ExploreStrip| {
    strip_window(count, app.ui.explore.strips[strip as usize], width).0
  };
  for (part, _, near) in laid_out(app, size) {
    if !near {
      continue;
    }
    match part {
      Part::Trending => {
        let columns = chart_window(app, width);
        songs.extend(
          app
            .ui
            .home
            .trending
            .iter()
            .skip(columns.start * home::SONG_ROWS)
            .take(columns.len() * home::SONG_ROWS)
            .filter_map(Track::thumb_url),
        );
      }
      Part::Charts(charts) => {
        let shown = strip(charts.playlists.len(), ExploreStrip::Charts);
        cards.extend(covers_of(&charts.playlists[shown]));
      }
      Part::Albums(albums) => {
        let shown = strip(albums.len(), ExploreStrip::Albums);
        cards.extend(covers_of(&albums[shown]));
      }
      Part::Artists(artists) => {
        let shown = strip(artists.len(), ExploreStrip::Artists);
        cards.extend(
          artists[shown]
            .iter()
            .filter_map(|artist| artist.avatar.clone()),
        );
      }
      Part::Moods(..) | Part::Loading(_) | Part::Failed(..) => {}
    }
  }
  (cards, songs)
}

pub(super) fn covers_of(albums: &[SavedAlbum]) -> impl Iterator<Item = String> {
  albums.iter().filter_map(|album| album.cover.clone())
}

/// Keeps the place of a card of a row far from the screen.
pub(super) fn placeholder<'a>() -> Element<'a, Message> {
  space()
    .width(card::CARD_WIDTH)
    .height(card::CARD_HEIGHT)
    .into()
}

/// The hover, enter and exit of a card of a row.
pub(super) fn card_hover(app: &App, grid: CardGrid, index: usize) -> (bool, Message, Message) {
  (
    app.ui.card_hover == Some((grid, index)),
    ui(UiMessage::CardHover(grid, index, true)),
    ui(UiMessage::CardHover(grid, index, false)),
  )
}

/// A playlist: opens, plays on hover, has the menu of a list.
pub(super) fn playlist_card<'a>(
  app: &App,
  roles: Roles,
  grid: CardGrid,
  index: usize,
  playlist: &SavedAlbum,
) -> Element<'a, Message> {
  let (hovered, enter, exit) = card_hover(app, grid, index);
  let list = ListRef::Album(Box::new(playlist.clone()));
  let author = playlist.artist.clone().unwrap_or_default();
  album_card(
    app,
    roles,
    AlbumCard {
      cover: playlist.cover.as_deref(),
      title: playlist.title.clone().unwrap_or_default(),
      sub: if author.is_empty() {
        app.i18n.t("Playlist")
      } else {
        author
      },
      side: card::CARD_WIDTH,
      hovered,
      inset: (card::ROW_PADDING_TOP, card::ROW_PADDING_BOTTOM),
      open: ui(UiMessage::OpenAlbum(Box::new(playlist.clone()))),
      play: Some(ui(UiMessage::List(
        Box::new(list.clone()),
        ListCommand::Play,
      ))),
      list: Some(list),
      round: false,
      enter,
      exit,
    },
  )
}

fn album<'a>(app: &App, roles: Roles, index: usize, album: &SavedAlbum) -> Element<'a, Message> {
  let grid = CardGrid::Explore(ExploreStrip::Albums);
  let (hovered, enter, exit) = card_hover(app, grid, index);
  let kind = app.i18n.t(album.kind.as_deref().unwrap_or("Album"));
  let artist = album.artist.as_deref().unwrap_or_default();
  album_card(
    app,
    roles,
    AlbumCard {
      cover: album.cover.as_deref(),
      title: album.title.clone().unwrap_or_default(),
      sub: format!("{kind} \u{b7} {artist}"),
      side: card::CARD_WIDTH,
      hovered,
      inset: (card::ROW_PADDING_TOP, card::ROW_PADDING_BOTTOM),
      open: ui(UiMessage::OpenAlbum(Box::new(album.clone()))),
      play: None,
      list: Some(ListRef::Album(Box::new(album.clone()))),
      round: false,
      enter,
      exit,
    },
  )
}

fn artist<'a>(app: &App, roles: Roles, index: usize, hit: &ArtistHit) -> Element<'a, Message> {
  let grid = CardGrid::Explore(ExploreStrip::Artists);
  let (hovered, enter, exit) = card_hover(app, grid, index);
  album_card(
    app,
    roles,
    AlbumCard {
      cover: hit.avatar.as_deref(),
      title: hit.name.clone(),
      sub: app.i18n.t("Artist"),
      side: card::CARD_WIDTH,
      hovered,
      inset: (card::ROW_PADDING_TOP, card::ROW_PADDING_BOTTOM),
      open: ui(UiMessage::OpenRelatedArtist(Box::new(hit.clone()))),
      play: None,
      list: None,
      round: true,
      enter,
      exit,
    },
  )
}

fn strip<'a>(
  app: &'a App,
  roles: Roles,
  strip: ExploreStrip,
  count: usize,
  near: bool,
  card: impl Fn(usize) -> Element<'a, Message> + 'a,
) -> Element<'a, Message> {
  albums_strip(
    app,
    roles,
    count,
    app.ui.explore.strips[strip as usize],
    move |offset| explore(ExploreMessage::StripScrolled(strip, offset)),
    move |range| {
      range
        .map(|index| if near { card(index) } else { placeholder() })
        .collect()
    },
  )
}

/// A mood or a genre: a stripe of its color and its name.
fn tile<'a>(
  roles: Roles,
  index: usize,
  title: &str,
  color: u32,
  width: f32,
) -> Element<'a, Message> {
  let stripe = if color == 0 {
    roles.outline
  } else {
    let [_, red, green, blue] = color.to_be_bytes();
    Color::from_rgb8(red, green, blue)
  };
  let radius = metrics::TILE_RADIUS;
  let padding = tokens::css(12.0);
  let name = ellipsize(
    title,
    tokens::text::CARD_TITLE,
    fonts::SEMIBOLD,
    (width - STRIPE - 2.0 * padding).max(0.0),
  );
  let body = row![
    container(space())
      .width(STRIPE)
      .height(Fill)
      .style(move |_| {
        container::Style::default()
          .background(stripe)
          .border(border::Border {
            radius: border::Radius {
              top_left: radius,
              bottom_left: radius,
              top_right: 0.0,
              bottom_right: 0.0,
            },
            ..border::Border::default()
          })
      }),
    container(home::line(
      name,
      tokens::text::CARD_TITLE,
      fonts::SEMIBOLD,
      roles.on_surface
    ))
    .padding(Padding::from([0.0, padding]))
    .center_y(Fill),
  ];
  let message = explore(ExploreMessage::OpenMood(index));
  let widget = button(body)
    .padding(0)
    .width(Fill)
    .height(TILE_HEIGHT)
    .clip(true)
    .style(move |_, status| {
      let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: Some(Background::Color(if hot {
          roles.highest
        } else {
          roles.container
        })),
        text_color: roles.on_surface,
        border: border::rounded(radius),
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  named_key(
    "explore-mood",
    &index,
    focusable(widget).on_activate(Some(message)).radius(radius),
  )
}

/// The tiles of a group, numbered from `first` among all of them.
fn tiles<'a>(roles: Roles, group: &MoodGroup, first: usize, width: f32) -> Element<'a, Message> {
  let columns = tile_columns(width);
  let side = (width - (columns - 1) as f32 * TILE_GAP) / columns as f32;
  let mut grid = Column::new().spacing(TILE_GAP).width(Fill);
  for (line, row) in group.tiles.chunks(columns).enumerate() {
    let start = first + line * columns;
    let mut cells = Row::with_children(
      row
        .iter()
        .enumerate()
        .map(|(column, found)| tile(roles, start + column, &found.title, found.color, side)),
    )
    .spacing(TILE_GAP);
    // An incomplete line keeps the width of the others.
    for _ in row.len()..columns {
      cells = cells.push(space().width(Fill));
    }
    grid = grid.push(cells);
  }
  grid.into()
}

/// What stands for a part that has nothing to show.
pub(super) fn waiting<'a>(app: &App, roles: Roles, error: Option<&str>) -> Element<'a, Message> {
  let content: Element<'a, Message> = match error {
    None => home::g_spinner(
      tokens::css(28.0),
      roles,
      app.now.saturating_duration_since(app.epoch),
    ),
    Some(error) => row![
      text(app.i18n.t(error))
        .size(tokens::text::CARD_TITLE)
        .color(roles.variant),
      action_pill(
        roles,
        app.i18n.t("Try again"),
        icons::SP_REFRESH,
        false,
        Some(explore(ExploreMessage::Retry)),
      ),
    ]
    .spacing(tokens::css(16.0))
    .align_y(iced::Center)
    .wrap()
    .into(),
  };
  container(content).center_x(Fill).center_y(Fill).into()
}

fn header<'a>(app: &'a App) -> Element<'a, Message> {
  let roles = Roles::of(app);
  let options: Vec<Option_> = app
    .ui
    .explore
    .choices
    .iter()
    .map(|choice| Option_ {
      value: choice.code.to_string(),
      label: choice.label.clone(),
    })
    .collect();
  let shown = app.shown_country();
  let picker = dropdown(Palette::of(app), options, shown, |code| {
    let code = crate::explore::COUNTRIES
      .iter()
      .find(|(known, _)| *known == code)
      .map_or(crate::explore::WORLD, |(known, _)| *known);
    explore(ExploreMessage::Country(code))
  });
  row![
    text(app.i18n.t("Explore"))
      .size(tokens::css(28.0))
      .font(fonts::BOLD)
      .color(roles.on_surface)
      .wrapping(Wrapping::None),
    space().width(Fill),
    named("explore-country", container(picker).width(PICKER)),
  ]
  .align_y(iced::Center)
  .height(HEADER)
  .into()
}

fn part<'a>(
  app: &'a App,
  roles: Roles,
  part: Part<'a>,
  near: bool,
  width: f32,
) -> Element<'a, Message> {
  let section = |glyph, title: &str, card_row, body| {
    home::section(roles, glyph, app.i18n.t(title), None, body, card_row)
  };
  match part {
    Part::Trending => section(
      icons::SECTION_TRENDING,
      "Trending",
      false,
      home::song_grid(
        app,
        roles,
        HomeRow::Chart,
        ListId::Trending,
        &app.ui.home.trending,
      ),
    ),
    Part::Charts(charts) => section(
      icons::QUEUE_MUSIC,
      "Charts",
      false,
      strip(
        app,
        roles,
        ExploreStrip::Charts,
        charts.playlists.len(),
        near,
        move |index| {
          let grid = CardGrid::Explore(ExploreStrip::Charts);
          playlist_card(app, roles, grid, index, &charts.playlists[index])
        },
      ),
    ),
    Part::Moods(index, group) => {
      let groups = app.ui.explore.moods.data.as_deref().unwrap_or_default();
      let first = groups
        .iter()
        .take(index)
        .map(|group| group.tiles.len())
        .sum();
      // The two groups of the page are named by Riff; any other keeps the name it comes with.
      let title = match (groups.len(), index) {
        (2, 0) => app.i18n.t("Moods & moments"),
        (2, 1) => app.i18n.t("Genres"),
        _ => group.title.clone(),
      };
      home::section(
        roles,
        icons::MUSIC_NOTE,
        title,
        None,
        tiles(roles, group, first, width),
        false,
      )
    }
    Part::Albums(albums) => section(
      icons::ALBUM,
      "New albums",
      false,
      strip(
        app,
        roles,
        ExploreStrip::Albums,
        albums.len(),
        near,
        move |index| album(app, roles, index, &albums[index]),
      ),
    ),
    Part::Artists(artists) => section(
      icons::SECTION_ARTISTS,
      "Popular artists",
      false,
      strip(
        app,
        roles,
        ExploreStrip::Artists,
        artists.len(),
        near,
        move |index| artist(app, roles, index, &artists[index]),
      ),
    ),
    Part::Loading(title) => section(
      icons::EXPLORE,
      title,
      false,
      container(waiting(app, roles, None)).height(STATE).into(),
    ),
    Part::Failed(title, error) => section(
      icons::EXPLORE,
      title,
      false,
      container(waiting(app, roles, Some(error)))
        .height(STATE)
        .into(),
    ),
  }
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  opened(
    app,
    responsive(move |size| {
      let mut content = column![header(app)].spacing(metrics::SECTION_GAP);
      if app.explore_failed() {
        let error = app.ui.explore.charts.error.as_deref();
        content = content.push(container(waiting(app, roles, error)).height(STATE * 2.0));
      } else {
        let width = content_width(size.width);
        for (found, height, near) in laid_out(app, size) {
          content = content.push(
            container(part(app, roles, found, near, width))
              .width(Fill)
              .height(height),
          );
        }
      }
      page(roles, PAGE_ID, content)
    })
    .width(Fill)
    .height(Fill)
    .into(),
  )
}
