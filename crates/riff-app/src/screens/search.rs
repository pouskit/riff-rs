//! Search results `#search-results-container` of Riff 44.1.1:
//! pastilles de filtre, carte d'artiste,
//! album row and track list, which scroll as one block with the page. The dimensions are in
//! pixels CSS convertis par [`tokens::css`] ; voir [`tokens::search_results`].

use super::common::{action_pill, fade_veil, list_context, track_row};
use super::home::{Roles, flat, loaded, page_scroll_style, play_button, primary_pill_style};
use super::right_panel::ellipsize;
use crate::app::{App, Message};
use crate::i18n::I18n;
use crate::motion::ViewPose;
use crate::search_results::is_empty;
use crate::theme::tokens::home as home_metrics;
use crate::theme::tokens::search_results as metrics;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{
  ArtistHit, ListCommand, ListId, ListRef, ROW_HEIGHT, SearchFilter, SearchNext, SearchPage,
  SearchTop, TrackCommand, UiMessage,
};
use crate::ui_ids::{named, named_key};
use crate::user_data::{SavedAlbum, Track};
use crate::visuals::spinner;
use crate::widgets::focus::focusable;
use crate::widgets::paged_row::Cards;
use crate::widgets::view_transition::view_transition;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{
  Column, Row, button, column, container, mouse_area, responsive, row, scrollable, sensor, space,
  stack, text,
};
use iced::{Background, Color, Element, Fill, FillPortion, Font, Padding, Point, Size, border};
use std::ops::Range;

const TABS: [(&str, SearchFilter); 6] = [
  ("All", SearchFilter::All),
  ("Songs", SearchFilter::Songs),
  ("Videos", SearchFilter::Videos),
  ("Albums", SearchFilter::Albums),
  ("Artists", SearchFilter::Artists),
  ("Playlists", SearchFilter::Playlists),
];

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

fn line<'a>(label: String, size: f32, font: Font, color: Color) -> Element<'a, Message> {
  text(label)
    .size(size)
    .font(font)
    .color(color)
    .line_height(LineHeight::Relative(tokens::home::H2_LINE))
    .wrapping(Wrapping::None)
    .into()
}

/// The All tab, with its card and rows above "More songs".
fn sectioned(app: &App) -> bool {
  !app.ui.search.plain && app.ui.search.shown() == SearchFilter::All
}

/// Rows of the response, in one list under the card. A track on the card is the first of the page: not listed twice.
#[must_use]
pub fn listed(page: &SearchPage) -> Range<usize> {
  let first = usize::from(matches!(page.top, Some(SearchTop::Track { .. })));
  first.min(page.head)..page.head
}

/// Card rows of the All tab, in order.
fn strips(app: &App) -> impl Iterator<Item = SearchFilter> {
  let page = app.ui.search.page();
  [
    (SearchFilter::Albums, !page.albums.is_empty()),
    (SearchFilter::Artists, !page.artists.is_empty()),
    (SearchFilter::Playlists, !page.playlists.is_empty()),
  ]
  .into_iter()
  .filter_map(|(filter, shown)| shown.then_some(filter))
}

fn has_more_songs(page: &SearchPage) -> bool {
  page.tracks.len() > page.head || page.next != SearchNext::End
}

/// Offset of the virtual list of tracks in the scrolling page.
#[must_use]
pub fn list_top(app: &App) -> f32 {
  if app.ui.search.plain {
    return home_metrics::MAIN_TOP;
  }
  let mut top = home_metrics::MAIN_TOP + metrics::CHIP_HEIGHT + metrics::CHIPS_MARGIN;
  if !sectioned(app) {
    return top;
  }
  let page = app.ui.search.page();
  if page.top.is_some() {
    top += metrics::TITLE_HEIGHT + metrics::TOP_HEIGHT + metrics::SECTION_MARGIN;
  }
  let rows = listed(page).len();
  if rows > 0 {
    top += metrics::TITLE_HEIGHT + rows as f32 * ROW_HEIGHT + metrics::SECTION_MARGIN;
  }
  top += strips(app).count() as f32 * metrics::ALBUMS_HEIGHT;
  if has_more_songs(page) {
    top += metrics::TITLE_HEIGHT;
  }
  top
}

/// `.search-chip` : fond `surface-container`, texte `on-surface-variant` ; survol `surface-container-high` ;
/// actif `primary-container`, graisse 600.
fn chip<'a>(app: &App, roles: Roles, label: &str, filter: SearchFilter) -> Element<'a, Message> {
  let active = app.ui.search.filter == filter;
  let message = ui(UiMessage::SetSearchFilter(filter));
  filter_chip(roles, app.i18n.t(label), active, message)
}

/// The pill of a filter, `label` already translated.
pub(super) fn filter_chip<'a>(
  roles: Roles,
  label: String,
  active: bool,
  message: Message,
) -> Element<'a, Message> {
  let font = if active {
    fonts::SEMIBOLD
  } else {
    fonts::MEDIUM
  };
  let content = container(
    text(label)
      .size(metrics::CHIP_TEXT)
      .font(font)
      .line_height(LineHeight::Relative(tokens::home::H2_LINE)),
  )
  .height(metrics::CHIP_HEIGHT)
  .align_y(Vertical::Center);
  let entry = button(content)
    .padding(
      Padding::ZERO
        .left(metrics::CHIP_PADDING_X)
        .right(metrics::CHIP_PADDING_X),
    )
    .height(metrics::CHIP_HEIGHT)
    .style(move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      let (fill, label) = if active {
        (roles.primary_container, roles.on_primary_container)
      } else if hovered {
        (roles.high, roles.on_surface)
      } else {
        (roles.container, roles.variant)
      };
      let style = button::Style {
        background: Some(Background::Color(fill)),
        text_color: label,
        border: border::rounded(metrics::CHIP_RADIUS),
        ..button::Style::default()
      };
      if active {
        style
      } else {
        roles.secondary(style, status)
      }
    })
    .on_press(message.clone());
  focusable(entry)
    .on_activate(Some(message))
    .radius(metrics::CHIP_RADIUS)
    .into()
}

fn chips<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let row = Row::with_children(
    TABS
      .iter()
      .map(|(label, filter)| chip(app, roles, label, *filter)),
  )
  .spacing(metrics::CHIPS_GAP);
  container(row)
    .padding(Padding::ZERO.bottom(metrics::CHIPS_MARGIN))
    .into()
}

/// Content of a `.search-album-card`.
pub(super) struct AlbumCard<'a> {
  pub cover: Option<&'a str>,
  pub title: String,
  pub sub: String,
  /// Card width and cover side.
  pub side: f32,
  pub hovered: bool,
  /// Top and bottom margins of the card, which leave room for the lift on hover.
  pub inset: (f32, f32),
  pub open: Message,
  /// "Play" button shown on the cover under the pointer.
  pub play: Option<Message>,
  /// The list of the context menu, if the card has one.
  pub list: Option<ListRef>,
  /// The cover is a disc (artist).
  pub round: bool,
  /// Pointer enter and exit messages.
  pub enter: Message,
  pub exit: Message,
}

/// `.search-album-card`: cover with 18 corners, title (600) and subtitle clipped by "…".
pub(super) fn album_card<'a>(app: &App, roles: Roles, card: AlbumCard<'_>) -> Element<'a, Message> {
  let AlbumCard {
    cover,
    title,
    sub,
    side,
    hovered,
    inset,
    open,
    play,
    list,
    round,
    enter,
    exit,
  } = card;
  let radius = border::Radius::from(if round {
    side / 2.0
  } else {
    metrics::COVER_RADIUS
  });
  let cover = cover
    .and_then(|url| loaded(app, url, side, side, radius))
    .unwrap_or_else(|| {
      let url_missing = cover.is_none_or(str::is_empty);
      let icon = url_missing.then(|| {
        container(icons::glyph_px(icons::ROW_FALLBACK, metrics::COVER_ICON))
          .style(move |_| container::Style::default().color(roles.outline))
          .into()
      });
      flat(side, side, roles.high, radius, icon)
    });
  // Added under the pointer only: the card images stay alone at rest.
  let cover = match play.filter(|_| hovered) {
    Some(play) => stack![
      cover,
      container(play_button(app, roles, play))
        .padding(home_metrics::CARD_PLAY_MARGIN)
        .align_right(Fill)
        .align_bottom(Fill)
    ]
    .into(),
    None => cover,
  };
  let title = ellipsize(&title, metrics::TITLE_TEXT, fonts::SEMIBOLD, side);
  let sub = ellipsize(&sub, metrics::SUB_TEXT, fonts::UI, side);
  // `.search-album-card:hover`: `translateY(-2px)`. The card height does not change.
  let lift = if hovered { metrics::CARD_LIFT } else { 0.0 };
  let body = column![
    space().height(inset.0 - lift),
    cover,
    space().height(metrics::CARD_GAP),
    line(
      title,
      metrics::TITLE_TEXT,
      fonts::SEMIBOLD,
      roles.on_surface
    ),
    space().height(metrics::INFO_GAP),
    line(sub, metrics::SUB_TEXT, fonts::UI, roles.variant),
    space().height(inset.1 + lift),
  ]
  .width(side);
  let entry = button(body)
    .padding(0)
    .width(side)
    .style(|_, _| button::Style::default())
    .on_press(open.clone());
  let mut entry = focusable(entry)
    .on_activate(Some(open))
    .radius(metrics::COVER_RADIUS);
  if let Some(list) = list {
    entry = entry.on_context(list_context(list));
  }
  mouse_area(entry).on_enter(enter).on_exit(exit).into()
}

/// What a result card shows, whatever its kind.
struct ResultCard<'a> {
  cover: Option<&'a str>,
  title: String,
  sub: String,
  open: Message,
  list: Option<ListRef>,
}

fn album_result<'a>(i18n: &I18n, album: &'a SavedAlbum) -> ResultCard<'a> {
  let artist = i18n
    .name(album.artist.as_deref().unwrap_or_default())
    .to_string();
  let sub = match album.year.as_deref() {
    Some(year) if !artist.is_empty() => format!("{artist} · {year}"),
    Some(year) => year.to_string(),
    None => artist,
  };
  ResultCard {
    cover: album.cover.as_deref(),
    title: i18n
      .name(album.title.as_deref().unwrap_or_default())
      .to_string(),
    sub,
    open: ui(UiMessage::OpenAlbum(Box::new(album.clone()))),
    list: Some(ListRef::Album(Box::new(album.clone()))),
  }
}

fn playlist_result<'a>(app: &App, playlist: &'a SavedAlbum) -> ResultCard<'a> {
  let mut card = album_result(&app.i18n, playlist);
  if card.sub.is_empty() {
    card.sub = app.i18n.t("Playlist");
  }
  card
}

fn artist_result<'a>(app: &App, artist: &'a ArtistHit) -> ResultCard<'a> {
  ResultCard {
    cover: artist.avatar.as_deref(),
    title: artist.name.clone(),
    sub: app.i18n.t("Artist"),
    open: ui(UiMessage::OpenSearchArtist(Box::new(artist.clone()))),
    list: None,
  }
}

fn result_card<'a>(
  app: &App,
  roles: Roles,
  kind: SearchFilter,
  index: usize,
  result: ResultCard<'_>,
) -> Element<'a, Message> {
  album_card(
    app,
    roles,
    AlbumCard {
      cover: result.cover,
      title: result.title,
      sub: result.sub,
      side: metrics::CARD_WIDTH,
      hovered: app.ui.search.card_hover == Some((kind, index)),
      inset: (metrics::ROW_PADDING_TOP, metrics::ROW_PADDING_BOTTOM),
      open: result.open,
      play: None,
      list: result.list,
      round: kind == SearchFilter::Artists,
      enter: ui(UiMessage::SearchCardHover(kind, index, true)),
      exit: ui(UiMessage::SearchCardHover(kind, index, false)),
    },
  )
}

/// Images of the cards of the screen (the rows ask for their own).
#[must_use]
pub fn card_covers(app: &App) -> Vec<String> {
  let page = app.ui.search.page();
  let mut covers = Vec::new();
  match &page.top {
    Some(SearchTop::Track { .. }) => {
      covers.extend(page.tracks.first().and_then(|track| app.cover_of(track)));
    }
    Some(SearchTop::Artist(artist)) => covers.extend(artist.avatar.clone()),
    Some(SearchTop::List(list)) => covers.extend(list.cover.clone()),
    None => {}
  }
  covers.extend(
    page
      .albums
      .iter()
      .chain(&page.playlists)
      .filter_map(|album| album.cover.clone()),
  );
  covers.extend(
    page
      .artists
      .iter()
      .filter_map(|artist| artist.avatar.clone()),
  );
  covers
}

/// Cards kept on each side of the visible part of an album strip.
const STRIP_MARGIN: usize = 2;

/// Cards the first built card of a strip is aligned to: it moves by whole blocks only, so the widget
/// states kept by slot (hover, focus) are reassigned to other cards less often.
const STRIP_BLOCK: usize = 8;

/// First card of the window of a strip scrolled by `offset`.
#[must_use]
pub fn strip_start(offset: f32) -> usize {
  let pitch = metrics::CARD_WIDTH + metrics::ROW_GAP;
  let first = (offset.max(0.0) / pitch).floor() as usize;
  first.saturating_sub(STRIP_MARGIN) / STRIP_BLOCK * STRIP_BLOCK
}

/// Cards to build for a strip of `count` cards seen through `width` and scrolled by `offset`, with the
/// widths of the spacers before and after them: the strip keeps its full width, so the scroll bar and
/// offsets are those of a strip that is built whole. An offset beyond the content is clamped.
pub fn strip_window(count: usize, offset: f32, width: f32) -> (std::ops::Range<usize>, f32, f32) {
  let pitch = metrics::CARD_WIDTH + metrics::ROW_GAP;
  let content = (count as f32 * pitch - metrics::ROW_GAP).max(0.0);
  let offset = offset.max(0.0).min((content - width).max(0.0));
  let last = ((offset + width) / pitch).ceil() as usize;
  let start = strip_start(offset).min(count);
  let end = last.saturating_add(STRIP_MARGIN).min(count).max(start);
  (
    start..end,
    start as f32 * pitch,
    (count - end) as f32 * pitch,
  )
}

/// `.search-albums-row`: the row of cards of the home ([`super::home::paged_cards`]) for a long list. `key` names it.
/// Only the cards near the visible part are built: `cards` receives their absolute indices.
pub(super) fn albums_strip<'a>(
  app: &'a App,
  roles: Roles,
  key: impl Into<String>,
  count: usize,
  offset: f32,
  on_scroll: impl Fn(f32) -> Message + Copy + 'a,
  cards: impl Fn(std::ops::Range<usize>) -> Vec<Element<'a, Message>> + 'a,
) -> Element<'a, Message> {
  let key = key.into();
  let height = metrics::ROW_PADDING_TOP + metrics::CARD_HEIGHT + metrics::ROW_PADDING_BOTTOM;
  responsive(move |size: Size| {
    let (range, lead, trail) = strip_window(count, offset, size.width);
    let cards = Row::with_children(cards(range)).spacing(metrics::ROW_GAP);
    let cards = Row::new()
      .push(space().width(lead))
      .push(cards)
      .push(space().width(trail));
    let spec = Cards {
      pitch: metrics::CARD_WIDTH + metrics::ROW_GAP,
      gap: metrics::ROW_GAP,
      middle: metrics::ROW_PADDING_TOP + metrics::CARD_WIDTH / 2.0,
      inset: tokens::home::ARROW_INSET,
    };
    super::home::paged_cards(app, roles, (&key, None), cards, (height, spec), on_scroll)
  })
  .width(Fill)
  .height(height)
  .into()
}

/// Title of a section, as high as its text, with "Show all" on the right when a tab holds the rest.
fn heading<'a>(
  app: &App,
  roles: Roles,
  label: &str,
  all: Option<SearchFilter>,
) -> Element<'a, Message> {
  let mut out = Row::new().align_y(Vertical::Center).push(
    container(line(
      app.i18n.t(label),
      metrics::H3_TEXT,
      fonts::BOLD,
      roles.on_surface,
    ))
    .width(Fill),
  );
  if let Some(filter) = all {
    let link = super::artist::toggle(app, roles, "Show all", UiMessage::SetSearchFilter(filter));
    out = out.push(named_key("search-all", &filter, link));
  }
  out.height(metrics::H3_TEXT * tokens::home::H2_LINE).into()
}

fn title<'a>(
  app: &App,
  roles: Roles,
  label: &str,
  all: Option<SearchFilter>,
) -> Element<'a, Message> {
  container(heading(app, roles, label, all))
    .height(metrics::TITLE_HEIGHT)
    .into()
}

/// `.search-albums-section`: title then a horizontal row of cards.
fn strip_section<'a>(app: &'a App, roles: Roles, kind: SearchFilter) -> Element<'a, Message> {
  let page = app.ui.search.page();
  let (label, count) = match kind {
    SearchFilter::Artists => ("Artists", page.artists.len()),
    SearchFilter::Playlists => ("Playlists", page.playlists.len()),
    _ => ("Albums", page.albums.len()),
  };
  let offset = kind
    .strip()
    .map_or(0.0, |strip| app.ui.search.strips[strip]);
  let cards = albums_strip(
    app,
    roles,
    format!("{kind:?}"),
    count,
    offset,
    move |offset| ui(UiMessage::SearchStripScrolled(kind, offset)),
    move |range| {
      range
        .filter_map(|index| {
          let result = match kind {
            SearchFilter::Artists => artist_result(app, page.artists.get(index)?),
            SearchFilter::Playlists => playlist_result(app, page.playlists.get(index)?),
            _ => album_result(&app.i18n, page.albums.get(index)?),
          };
          Some(result_card(app, roles, kind, index, result))
        })
        .collect()
    },
  );
  column![
    heading(app, roles, label, Some(kind)),
    cards,
    space().height(metrics::SECTION_MARGIN),
  ]
  .width(Fill)
  .into()
}

/// Button of the card that opens the page of an artist, an album or a playlist.
const VIEW_PAGE: &str = "View page";

/// What the card of the best result shows and does.
struct Top {
  cover: Option<String>,
  round: bool,
  title: String,
  sub: String,
  open: Message,
  play: Option<Message>,
  /// Second button: label, icon and message.
  other: (&'static str, &'static str, Message),
  context: Option<Box<dyn Fn(Point) -> Message>>,
}

fn top_content(app: &App, page: &SearchPage) -> Option<Top> {
  let kind_and = |kind: &str, rest: &str| {
    let kind = app.i18n.t(kind);
    if rest.is_empty() {
      kind
    } else {
      format!("{kind} \u{2022} {rest}")
    }
  };
  let first = ui(UiMessage::RowActivated(ListId::Search, 0));
  Some(match page.top.as_ref()? {
    SearchTop::Track { video } => {
      let track: &Track = page.tracks.first()?;
      Top {
        cover: app.cover_of(track),
        round: false,
        title: app.i18n.name(track.title_text()).to_string(),
        sub: kind_and(
          if *video { "Video" } else { "Song" },
          app.i18n.name(&track.artist_text()),
        ),
        open: first.clone(),
        play: Some(first),
        other: (
          "Radio",
          icons::RADIO,
          ui(UiMessage::RowCommand(
            ListId::Search,
            0,
            TrackCommand::StartRadio,
          )),
        ),
        context: Some(Box::new(|position| {
          ui(UiMessage::RowMenu(ListId::Search, 0, position))
        })),
      }
    }
    SearchTop::Artist(artist) => {
      let audience = (artist.fans > 0).then(|| {
        app
          .i18n
          .t("{n} listeners")
          .replace("{n}", &app.i18n.number(artist.fans))
      });
      let open = ui(UiMessage::OpenSearchArtist(Box::new(artist.clone())));
      Top {
        cover: artist.avatar.clone(),
        round: true,
        title: artist.name.clone(),
        sub: kind_and("Artist", audience.as_deref().unwrap_or("")),
        open: open.clone(),
        other: (VIEW_PAGE, icons::SECTION_ARTISTS, open),
        // The songs of the artist come first in the response.
        play: (!page.tracks.is_empty()).then_some(first),
        context: None,
      }
    }
    SearchTop::List(list) => {
      let reference = ListRef::Album(list.clone());
      let open = ui(UiMessage::OpenAlbum(list.clone()));
      Top {
        cover: list.cover.clone(),
        round: false,
        title: app
          .i18n
          .name(list.title.as_deref().unwrap_or_default())
          .to_string(),
        sub: kind_and(
          list.kind.as_deref().unwrap_or("Album"),
          app.i18n.name(list.artist.as_deref().unwrap_or("")),
        ),
        open: open.clone(),
        other: (VIEW_PAGE, icons::ALBUM, open),
        play: Some(ui(UiMessage::List(
          Box::new(reference.clone()),
          ListCommand::Play,
        ))),
        context: Some(Box::new(list_context(reference))),
      }
    }
  })
}

/// Card of the best result, as wide as the page: cover, title, "Song • Daft Punk", then its buttons. A narrow page
/// keeps "Play" only: a click on the card does the same as the other one, or its context menu offers it.
fn top_card<'a>(app: &'a App, roles: Roles, content: Top) -> Element<'a, Message> {
  let Top {
    cover,
    round,
    title,
    sub,
    open,
    play,
    other,
    context,
  } = content;
  let side = metrics::TOP_COVER;
  let radius = border::Radius::from(if round {
    side / 2.0
  } else {
    metrics::COVER_RADIUS
  });
  let cover = cover
    .and_then(|url| loaded(app, &url, side, side, radius))
    .unwrap_or_else(|| flat(side, side, roles.high, radius, None));
  let clipped = move |label: String, size: f32, font: Font, color: Color| {
    responsive(move |room| line(ellipsize(&label, size, font, room.width), size, font, color))
      .height(size * tokens::home::H2_LINE)
  };
  let text = column![
    clipped(title, metrics::TOP_TEXT, fonts::BOLD, roles.on_surface),
    clipped(sub, metrics::TOP_SUB_TEXT, fonts::UI, roles.variant),
  ]
  .width(Fill);
  let play_label = app.i18n.t("Play");
  let (other_label, other_icon, other_message) = other;
  let other_label = app.i18n.t(other_label);
  let pills = responsive(move |room| {
    let play = action_pill(
      roles,
      play_label.clone(),
      icons::PL_PLAY,
      true,
      play.clone(),
    );
    let other = (room.width >= metrics::TOP_PILLS_WIDTH).then(|| {
      named(
        "search-top-other",
        action_pill(
          roles,
          other_label.clone(),
          other_icon,
          false,
          Some(other_message.clone()),
        ),
      )
    });
    container(
      Row::new()
        .push(named("search-top-play", play))
        .push(other)
        .spacing(metrics::TOP_PILLS_GAP),
    )
    .align_right(Fill)
    .center_y(Fill)
    .into()
  })
  .width(FillPortion(2));
  let body = row![
    cover,
    container(text).width(FillPortion(3)).center_y(Fill),
    pills
  ]
  .spacing(metrics::TOP_GAP)
  .align_y(Vertical::Center)
  .width(Fill)
  .height(Fill);
  let entry = button(body)
    .padding(metrics::TOP_PADDING)
    .width(Fill)
    .height(metrics::TOP_HEIGHT)
    .style(move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: Some(Background::Color(if hovered {
          roles.high
        } else {
          roles.container
        })),
        text_color: roles.on_surface,
        border: border::rounded(metrics::TOP_RADIUS),
        ..button::Style::default()
      }
    })
    .on_press(open.clone());
  let mut card = focusable(entry)
    .on_activate(Some(open))
    .radius(metrics::TOP_RADIUS);
  if let Some(context) = context {
    card = card.on_context(context);
  }
  // `m3FadeUp 260ms both`: 10 px translation and opacity, with no CSS clipping (the clip extends from the translation).
  view_transition(
    named("search-top", card),
    app.entry_motion.artist_pose(app.now),
    fade_veil(app, roles.page),
  )
  .pop(0.0)
  .spill(tokens::fade_up::OFFSET)
  .into()
}

/// The card, then the rows of the response in one list.
fn best_results<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  let page = app.ui.search.page();
  let mut out = Column::new().width(Fill);
  if let Some(content) = top_content(app, page) {
    out = out
      .push(title(app, roles, "Top result", None))
      .push(top_card(app, roles, content))
      .push(space().height(metrics::SECTION_MARGIN));
  }
  let rows = listed(page);
  if !rows.is_empty() {
    out = out
      .push(title(app, roles, "Songs", Some(SearchFilter::Songs)))
      .extend(rows.map(|index| track_row(app, ListId::Search, index)))
      .push(space().height(metrics::SECTION_MARGIN));
  }
  out.into()
}

/// The virtual list of the rows from `head`.
fn list<'a>(app: &'a App) -> Element<'a, Message> {
  let page = app.ui.search.page();
  let head = page.head.min(page.tracks.len());
  let rows = app
    .ui
    .list(ListId::Search)
    .window(page.tracks.len() - head, move |index| {
      track_row(app, ListId::Search, head + index)
    });
  container(rows).id(crate::list_keys::SEARCH_BLOCK_ID).into()
}

/// Every card of the tab, wrapped: the cards of the rows, so their titles end with "…".
fn grid<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  let page = app.ui.search.page();
  let kind = app.ui.search.shown();
  let cards: Vec<Element<'a, Message>> = match kind {
    SearchFilter::Artists => page
      .artists
      .iter()
      .map(|artist| artist_result(app, artist))
      .enumerate()
      .map(|(index, result)| result_card(app, roles, kind, index, result))
      .collect(),
    SearchFilter::Playlists => page
      .playlists
      .iter()
      .map(|playlist| playlist_result(app, playlist))
      .enumerate()
      .map(|(index, result)| result_card(app, roles, kind, index, result))
      .collect(),
    _ => page
      .albums
      .iter()
      .map(|album| {
        // Under its own tab, a release says what it is: the rows of All have no room for it.
        let what = app.i18n.t(album.kind.as_deref().unwrap_or("Album"));
        let mut result = album_result(&app.i18n, album);
        result.sub = match album.artist.as_deref().map(|artist| app.i18n.name(artist)) {
          Some(artist) => format!("{what} · {artist}"),
          None => what,
        };
        result
      })
      .enumerate()
      .map(|(index, result)| result_card(app, roles, kind, index, result))
      .collect(),
  };
  Row::from_vec(cards).spacing(metrics::ROW_GAP).wrap().into()
}

fn retry<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let pill = action_pill(
    roles,
    app.i18n.t("Retry"),
    icons::SP_REFRESH,
    false,
    Some(ui(UiMessage::SearchRetry)),
  );
  container(pill)
    .padding([metrics::TITLE_GAP, 0.0])
    .width(Fill)
    .align_x(Horizontal::Center)
    .into()
}

/// Under the rows: the spinner of the following page, "Retry" after its failure, else the sensor that asks
/// for it once the end comes near.
fn more<'a>(app: &App, roles: Roles) -> Option<Element<'a, Message>> {
  let search = &app.ui.search;
  let page = search.page();
  if page.loading_more {
    let shape = spinner::shape_spinner(metrics::MORE_STAGE, app.shape_pose(), roles.variant);
    return Some(
      container(shape)
        .padding([metrics::TITLE_GAP, 0.0])
        .width(Fill)
        .align_x(Horizontal::Center)
        .into(),
    );
  }
  if page.more_failed {
    return Some(retry(app, roles));
  }
  if page.next == SearchNext::End {
    return None;
  }
  let count = page.tracks.len() + page.albums.len() + page.artists.len() + page.playlists.len();
  Some(
    sensor(space().width(Fill).height(1.0))
      .key((search.token, search.shown(), count))
      .on_show(|_| ui(UiMessage::SearchEnd))
      .anticipate(metrics::ANTICIPATE)
      .into(),
  )
}

/// `.m3-search-loader-wrap`: the rotating shape, and on error the icon and the error box.
fn loader<'a>(app: &App, roles: Roles, error: Option<&str>) -> Element<'a, Message> {
  let share = if error.is_some() {
    metrics::LOADER_FILL_ERROR
  } else {
    metrics::LOADER_FILL
  };
  // `.m3-search-loader` is a `.m3-btn-shape-spinner`: the loop of `startButtonShapeSpinners`, shared
  // with the play button: same pose (shape and rotation) as all displayed spinners, on the `App` clock.
  let shape = spinner::shape_spinner(
    metrics::LOADER_STAGE,
    app.shape_pose(),
    Color {
      a: share,
      ..roles.on_surface
    },
  );
  let mut stage = stack![shape]
    .width(metrics::LOADER_STAGE)
    .height(metrics::LOADER_STAGE);
  if error.is_some() {
    // `transition` of opacity and scale after 180 ms, started with the error box; `transform-origin`
    // at the center of the scene (default value). The opacity goes through the alpha of the glyph color.
    let pose = app.entry_motion.error_icon_pose(app.now);
    let share = pose.map_or(1.0, |pose| pose.opacity);
    stage = stage.push(
      view_transition(
        container(icons::glyph_px(icons::SEARCH_ERROR, metrics::ERROR_ICON))
          .center(Fill)
          .style(move |_| {
            container::Style::default().color(Color {
              a: metrics::ERROR_ICON_OPACITY * share,
              ..roles.on_surface
            })
          }),
        pose.map(|pose| ViewPose {
          opacity: 1.0,
          ..pose
        }),
        None,
      )
      .centered(),
    );
  }
  let slot: Element<'a, Message> = match error {
    Some(error) => error_box(app, roles, error),
    None => space().into(),
  };
  container(
    column![stage, slot]
      .spacing(metrics::LOADER_GAP)
      .align_x(Horizontal::Center),
  )
  .padding(Padding {
    top: metrics::LOADER_PADDING_Y,
    right: metrics::LOADER_PADDING_X,
    bottom: metrics::LOADER_PADDING_Y,
    left: metrics::LOADER_PADDING_X,
  })
  .width(Fill)
  .align_x(Horizontal::Center)
  .into()
}

/// `.m3-search-error-box`: title, monospace detail and diagnostic copy button. `m3ErrFadeIn`: invisible 220 ms, then opacity and
/// `translateY(8px)` en 320 ms `ease`.
fn error_box<'a>(app: &App, roles: Roles, error: &str) -> Element<'a, Message> {
  let title = text(
    app
      .i18n
      .t("Error while fetching tracks. Please report this to GitHub WITH logs / diagnostics."),
  )
  .size(metrics::ERROR_TITLE_TEXT)
  .font(fonts::SEMIBOLD)
  .color(roles.on_surface)
  .line_height(LineHeight::Relative(1.45))
  .align_x(Horizontal::Center);
  let detail = container(
    text(app.i18n.t(error))
      .size(metrics::ERROR_DETAIL_TEXT)
      .font(Font::MONOSPACE)
      .color(roles.variant),
  )
  .padding([
    metrics::ERROR_DETAIL_PADDING_Y,
    metrics::ERROR_DETAIL_PADDING_X,
  ])
  .style(move |_| {
    container::Style::default()
      .background(Color {
        a: metrics::ERROR_DETAIL_SHARE,
        ..roles.on_surface
      })
      .border(border::rounded(metrics::ERROR_DETAIL_RADIUS))
  });
  let copy = button(
    container(
      text(app.i18n.t("Copy error & diagnostics"))
        .size(metrics::ERROR_BUTTON_TEXT)
        .font(fonts::MEDIUM),
    )
    .height(Fill)
    .align_y(Vertical::Center),
  )
  .padding(
    Padding::ZERO
      .left(metrics::ERROR_BUTTON_PADDING_X)
      .right(metrics::ERROR_BUTTON_PADDING_X),
  )
  .height(metrics::ERROR_BUTTON_HEIGHT)
  .style(primary_pill_style(roles))
  .on_press(ui(UiMessage::CopySearchError));
  let content = column![
    title,
    detail,
    container(copy).padding(Padding::ZERO.top(metrics::ERROR_BUTTON_MARGIN))
  ]
  .spacing(metrics::ERROR_GAP)
  .align_x(Horizontal::Center)
  .max_width(metrics::ERROR_MAX_WIDTH);
  view_transition(
    content,
    app.entry_motion.error_pose(app.now),
    fade_veil(app, roles.page),
  )
  .pop(0.0)
  .spill(metrics::ERROR_FADE_OFFSET)
  .into()
}

/// `text` on two lines of `width` at most, the second one cut with "\u{2026}" when it cannot hold the rest.
fn two_lines(text: &str, size: f32, font: Font, width: f32) -> (String, Option<String>) {
  let cut = ellipsize(text, size, font, width);
  let Some(fits) = cut.strip_suffix('\u{2026}').filter(|_| cut != text) else {
    return (cut, None);
  };
  // The first line breaks at its last space; a single word breaks anywhere.
  let end = fits.rfind(' ').filter(|&at| at > 0).unwrap_or(fits.len());
  let (first, rest) = text.split_at(end);
  let second = ellipsize(rest.trim_start(), size, font, width);
  (first.to_string(), Some(second))
}

/// An empty page: what was not found, then what to do about it (another spelling, the other platform, a past search).
fn no_results<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let message = app
    .i18n
    .t("No results for \u{201c}{query}\u{201d}")
    .replace("{query}", &app.ui.search.query);
  let heading = |label: String| line(label, metrics::NOTHING_TEXT, fonts::BOLD, roles.on_surface);
  let (first, second) = two_lines(
    &message,
    metrics::NOTHING_TEXT,
    fonts::BOLD,
    metrics::NOTHING_WIDTH,
  );
  let said = column![heading(first)]
    .push(second.map(heading))
    .push(line(
      app.i18n.t("Check the spelling"),
      metrics::HINT_TEXT,
      fonts::UI,
      roles.variant,
    ))
    .align_x(Horizontal::Center);
  let (label, glyph, platform) = if app.ui.search.plain {
    ("Search on YouTube Music", icons::PLATFORM_YTM, "ytmusic")
  } else {
    ("Search on SoundCloud", icons::PLATFORM_SC, "soundcloud")
  };
  let elsewhere = action_pill(
    roles,
    app.i18n.t(label),
    glyph,
    false,
    Some(ui(UiMessage::SearchOn(platform.to_string()))),
  );
  let past: Vec<Element<'a, Message>> = app
    .recent_queries()
    .into_iter()
    .map(|query| {
      let label = ellipsize(
        query,
        metrics::CHIP_TEXT,
        fonts::MEDIUM,
        metrics::NOTHING_CHIP_WIDTH,
      );
      let message = ui(UiMessage::SearchAgain(query.to_string()));
      filter_chip(roles, label, false, message)
    })
    .collect();
  let past = (!past.is_empty()).then(|| {
    column![
      line(
        app.i18n.t("Recent searches"),
        metrics::HINT_TEXT,
        fonts::MEDIUM,
        roles.variant,
      ),
      container(Row::with_children(past).spacing(metrics::CHIPS_GAP).wrap())
        .max_width(metrics::NOTHING_WIDTH),
    ]
    .spacing(metrics::CHIPS_GAP)
    .align_x(Horizontal::Center)
  });
  let content = column![said, elsewhere]
    .push(past)
    .spacing(metrics::NOTHING_GAP)
    .align_x(Horizontal::Center);
  container(content)
    .padding([metrics::HINT_PADDING_Y, 0.0])
    .width(Fill)
    .align_x(Horizontal::Center)
    .into()
}

/// The rows and cards of the tab on screen, or its loader, error or empty message.
fn results<'a>(
  app: &'a App,
  roles: Roles,
  page_column: Column<'a, Message>,
) -> Column<'a, Message> {
  let page = app.ui.search.page();
  if page.loading {
    return page_column.push(loader(app, roles, None));
  }
  if let Some(error) = &page.error {
    return page_column
      .push(loader(app, roles, Some(error)))
      .push(retry(app, roles));
  }
  if page.asked && is_empty(page) && page.next == SearchNext::End {
    return page_column.push(no_results(app, roles));
  }
  let mut out = page_column;
  match app.ui.search.shown() {
    SearchFilter::All if !app.ui.search.plain => {
      let mut found = Column::new()
        .width(Fill)
        .push(best_results(app, roles))
        .extend(strips(app).map(|kind| strip_section(app, roles, kind)));
      if has_more_songs(page) {
        found = found
          .push(title(app, roles, "More songs", None))
          .push(list(app));
      }
      // The card and the strips stay stops of Tab.
      out = out.push(crate::list_keys::keyed(app, ListId::Search, found).keep_stops());
    }
    SearchFilter::All | SearchFilter::Songs | SearchFilter::Videos => {
      out = out.push(crate::list_keys::keyed(app, ListId::Search, list(app)));
    }
    SearchFilter::Albums | SearchFilter::Artists | SearchFilter::Playlists => {
      out = out.push(grid(app, roles));
    }
  }
  out.extend(more(app, roles))
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let mut page = Column::new().width(Fill);
  if !app.ui.search.plain {
    page = page.push(chips(app, roles));
  }
  let content = container(results(app, roles, page)).padding(Padding {
    top: home_metrics::MAIN_TOP,
    // The 5 px scrollbar takes its place in the page (measured: right edge at 1568 px).
    right: home_metrics::MAIN_RIGHT + home_metrics::SCROLLBAR,
    bottom: home_metrics::MAIN_BOTTOM,
    left: home_metrics::MAIN_LEFT,
  });
  scrollable(content)
    .id(ListId::Search.scroll_id())
    .direction(Direction::Vertical(
      Scrollbar::new()
        .width(home_metrics::SCROLLBAR)
        .scroller_width(home_metrics::SCROLLBAR)
        .margin(0),
    ))
    .on_scroll(|viewport| {
      ui(UiMessage::SearchScrolled(
        viewport.absolute_offset().y,
        viewport.bounds().height,
      ))
    })
    .style(move |_, status| page_scroll_style(roles, status))
    .width(Fill)
    .height(Fill)
    .into()
}

#[cfg(test)]
mod tests {
  use super::super::right_panel::text_width;
  use super::*;
  use crate::i18n::I18n;
  use crate::settings::NativeSettings;
  use crate::ui::SearchNext;
  use crate::window::PersistedWindowState;

  /// An app showing `page` on the tab `filter`.
  fn app(filter: SearchFilter, page: SearchPage) -> App {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    );
    app.ui.search.filter = filter;
    *app.ui.search.page_mut(filter) = page;
    app
  }

  /// `tracks` tracks, the first `head` above "More songs".
  fn page(tracks: usize, head: usize, top: Option<SearchTop>) -> SearchPage {
    SearchPage {
      asked: true,
      tracks: vec![Track::default(); tracks],
      head,
      top,
      ..SearchPage::default()
    }
  }

  /// The list top, to the rounding of the sum.
  #[track_caller]
  fn at(app: &App, expected: f32) {
    let top = list_top(app);
    assert!((top - expected).abs() < 0.01, "{top} != {expected}");
  }

  fn base() -> f32 {
    home_metrics::MAIN_TOP + metrics::CHIP_HEIGHT + metrics::CHIPS_MARGIN
  }

  /// Width of the row built from the window: spacers, visible cards and the gaps between cards.
  fn built_width(window: &(std::ops::Range<usize>, f32, f32)) -> f32 {
    let shown = window.0.len();
    window.1
      + window.2
      + shown as f32 * metrics::CARD_WIDTH
      + shown.saturating_sub(1) as f32 * metrics::ROW_GAP
  }

  fn full_width(count: usize) -> f32 {
    if count == 0 {
      return 0.0;
    }
    count as f32 * metrics::CARD_WIDTH + (count - 1) as f32 * metrics::ROW_GAP
  }

  #[test]
  fn the_strip_window_keeps_the_total_width_at_every_position() {
    let pitch = metrics::CARD_WIDTH + metrics::ROW_GAP;
    let view = 1000.0;
    for count in [0, 1, 3, 100] {
      let max = (full_width(count) - view).max(0.0);
      for offset in [0.0, max / 2.0, max, max + 5000.0, -10.0, f32::NAN] {
        let window = strip_window(count, offset, view);
        assert!(window.0.end <= count);
        let diff = (built_width(&window) - full_width(count)).abs();
        assert!(diff < 0.01, "count {count} offset {offset}: {diff}");
      }
    }
    let middle = strip_window(100, 50.0 * pitch, view);
    assert!(middle.0.contains(&50));
    assert!(middle.0.len() < 20, "{:?}", middle.0);
    assert_eq!(strip_window(100, 0.0, view).0.start, 0);
    assert_eq!(strip_window(100, 1.0e9, view).0.end, 100);
  }

  #[test]
  fn a_strip_that_fits_its_width_is_built_whole_whatever_the_stale_offset() {
    let window = strip_window(3, 4000.0, 2000.0);
    assert_eq!(window.0, 0..3);
    assert_eq!((window.1, window.2), (0.0, 0.0));
  }

  #[test]
  fn every_row_of_the_response_is_in_one_list_but_the_track_of_the_card() {
    let track = Some(SearchTop::Track { video: false });
    let artist = Some(SearchTop::Artist(ArtistHit::default()));
    for (page, rows) in [
      (page(10, 10, track.clone()), 1..10),
      (page(10, 10, artist), 0..10),
      (page(10, 10, None), 0..10),
      (page(1, 1, track.clone()), 1..1),
      (page(0, 0, track), 0..0),
    ] {
      assert_eq!(listed(&page), rows);
    }
  }

  #[test]
  fn the_virtual_list_starts_under_the_blocks_above_it() {
    let top = Some(SearchTop::Track { video: false });
    let mut all = page(30, 9, top);
    all.albums = vec![SavedAlbum::default()];
    all.artists = vec![ArtistHit::default()];
    let above = base()
      + metrics::TITLE_HEIGHT
      + metrics::TOP_HEIGHT
      + metrics::SECTION_MARGIN
      // The track of the card is not listed again.
      + metrics::TITLE_HEIGHT
      + 8.0 * ROW_HEIGHT
      + metrics::SECTION_MARGIN
      + 2.0 * metrics::ALBUMS_HEIGHT
      + metrics::TITLE_HEIGHT;
    at(&app(SearchFilter::All, all.clone()), above);
    for filter in [SearchFilter::Songs, SearchFilter::Videos] {
      at(&app(filter, all.clone()), base());
    }
    let mut plain = app(SearchFilter::All, page(12, 0, None));
    plain.ui.search.plain = true;
    at(&plain, home_metrics::MAIN_TOP);
  }

  #[test]
  fn cards_without_a_track_still_lead_to_more_songs() {
    let mut cards = page(0, 0, None);
    cards.albums = vec![SavedAlbum::default()];
    cards.next = SearchNext::Songs;
    assert_eq!(
      list_top(&app(SearchFilter::All, cards)),
      base() + metrics::ALBUMS_HEIGHT + metrics::TITLE_HEIGHT
    );
  }

  /// Measured on `03-resultats-recherche.png`: under the chips and one card row, a track centered at 465 px,
  /// i.e. 435 px of list height in a panel starting at 97 px, padding included in `list_top` (1920 x 1080).
  #[test]
  fn the_first_row_lands_where_riff_puts_it() {
    let mut one = page(0, 0, None);
    one.albums = vec![SavedAlbum::default()];
    let top = list_top(&app(SearchFilter::All, one));
    let center = 97.2 + top + tokens::track_row::HEIGHT / 2.0;
    assert!((center - 465.0).abs() < 1.5, "{center}");
  }

  #[test]
  fn the_card_and_its_play_button_act_on_their_kind_of_result() {
    let album = Box::new(SavedAlbum {
      id: Some("MPREb_1".to_string()),
      kind: Some("Single".to_string()),
      artist: Some("Daft Punk".to_string()),
      ..SavedAlbum::default()
    });
    let playlist = Box::new(SavedAlbum {
      id: Some("VL1".to_string()),
      kind: Some("Playlist".to_string()),
      ..SavedAlbum::default()
    });
    let artist = ArtistHit {
      name: "Daft Punk".to_string(),
      ..ArtistHit::default()
    };
    let row = "Some(Ui(RowActivated(Search, 0)))";
    for (top, tracks, sub, opens, plays) in [
      (
        SearchTop::Track { video: false },
        1,
        "Song",
        "Ui(RowActivated(Search, 0))",
        row,
      ),
      (
        SearchTop::Track { video: true },
        1,
        "Video",
        "Ui(RowActivated(Search, 0))",
        row,
      ),
      (
        SearchTop::Artist(artist.clone()),
        3,
        "Artist",
        "Ui(OpenSearchArtist(",
        row,
      ),
      // An artist without a song of his in the response has nothing to play.
      (
        SearchTop::Artist(artist),
        0,
        "Artist",
        "Ui(OpenSearchArtist(",
        "None",
      ),
      (
        SearchTop::List(album),
        0,
        "Single \u{2022} Daft Punk",
        "Ui(OpenAlbum(",
        "Some(Ui(List(Album(",
      ),
      (
        SearchTop::List(playlist),
        0,
        "Playlist",
        "Ui(OpenAlbum(",
        "Some(Ui(List(Album(",
      ),
    ] {
      let shown = app(SearchFilter::All, page(tracks, tracks, Some(top)));
      let card = top_content(&shown, shown.ui.search.page()).expect("card");
      assert!(card.sub.starts_with(sub), "{}", card.sub);
      let open = format!("{:?}", card.open);
      assert!(open.starts_with(opens), "{open}");
      let play = format!("{:?}", card.play);
      assert!(play.starts_with(plays), "{play}");
      if plays.contains("List") {
        assert!(play.ends_with("Play)))"), "{play}");
      }
    }
  }

  #[test]
  fn a_long_query_is_cut_on_the_second_line() {
    let width = 200.0;
    let fits = |line: &str| text_width(line, 22.0, fonts::BOLD) <= width;
    assert_eq!(
      two_lines("No results", 22.0, fonts::BOLD, width),
      ("No results".to_string(), None)
    );
    let long = "No results for \u{201c}one two three four five six seven eight nine ten eleven twelve\u{201d}";
    let (first, second) = two_lines(long, 22.0, fonts::BOLD, width);
    let second = second.expect("two lines");
    assert!(fits(&first) && fits(&second), "{first} / {second}");
    assert!(long.starts_with(&format!("{first} ")), "{first}");
    assert!(second.ends_with('\u{2026}'), "{second}");
    // One word without a space breaks anywhere.
    let (first, second) = two_lines(&"a".repeat(400), 22.0, fonts::BOLD, width);
    assert!(fits(&first) && fits(&second.expect("two lines")));
  }
}
