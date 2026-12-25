//! "Albums" view `#view-albums` of Riff 44.1.1 (`index.html:666`, `app.js:9481-9526`): no header, the
//! `#saved-albums-grid` grid of saved albums, or its empty message. Dimensions are in pixels
//! CSS convertis par [`tokens::css`] ; voir [`tokens::albums`].

use super::common::main_page;
use super::home::Roles;
use super::search::{AlbumCard, album_card};
use crate::app::{App, Message};
use crate::theme::tokens::albums as metrics;
use crate::theme::tokens::home as page;
use crate::theme::tokens::search_results as card;
use crate::ui::{CardGrid, ListRef, UiMessage};
use iced::alignment::Horizontal;
use iced::widget::{Column, Row, container, keyed_column, responsive, sensor, space, text};
use iced::{Element, Fill, Padding, Size};
use std::ops::Range;

const PAGE_ID: &str = "page-albums";

/// Columns of `repeat(auto-fill, minmax(180px, 1fr))` for a usable width `width`.
#[must_use]
pub fn grid_columns(width: f32) -> (usize, f32) {
  let columns = (((width + metrics::GRID_GAP) / (metrics::GRID_MIN + metrics::GRID_GAP)).floor()
    as usize)
    .max(1);
  let gaps = (columns - 1) as f32 * metrics::GRID_GAP;
  (columns, (width - gaps) / columns as f32)
}

/// Height of a grid card of side `side`: cover, gap, title, gap, subtitle.
fn card_height(side: f32) -> f32 {
  side
    + card::CARD_GAP
    + card::TITLE_TEXT * page::H2_LINE
    + card::INFO_GAP
    + card::SUB_TEXT * page::H2_LINE
}

/// Grid layout in a page of `size`: columns, card side, scrollbar.
#[must_use]
pub fn layout(size: Size, count: usize) -> (usize, f32, bool) {
  let width = |overflow: bool| {
    size.width
      - page::MAIN_LEFT
      - page::MAIN_RIGHT
      - if overflow { page::SCROLLBAR } else { 0.0 }
      - 2.0 * metrics::GRID_PADDING_SIDE
  };
  let overflows = |columns: usize, side: f32| {
    let rows = count.div_ceil(columns) as f32;
    count > 0
      && page::MAIN_TOP
        + metrics::GRID_PADDING_TOP
        + rows * card_height(side)
        + (rows - 1.0) * metrics::GRID_GAP
        + metrics::GRID_PADDING_BOTTOM
        + page::MAIN_BOTTOM
        > size.height
  };
  let (columns, side) = grid_columns(width(false));
  if overflows(columns, side) {
    let (columns, side) = grid_columns(width(true));
    (columns, side, true)
  } else {
    (columns, side, false)
  }
}

/// Albums asked for before the page has reported its first scroll event (`on_scroll` is silent
/// while the content fits the page).
pub const INITIAL_WANTED: usize = 48;

/// Vertical step between two rows of the grid.
#[must_use]
pub fn row_pitch(side: f32) -> f32 {
  card_height(side) + metrics::GRID_GAP
}

/// Rows of the grid to build for a page of `size` scrolled by `offset`, and the spacers that keep the
/// height of the whole grid. The same window drives the view and the covers to load.
#[derive(Debug, Clone, PartialEq)]
pub struct GridWindow {
  pub columns: usize,
  pub side: f32,
  pub overflow: bool,
  pub rows: Range<usize>,
  /// Height of the space standing for the rows before the window.
  pub top: f32,
  /// Height of the space standing for the rows after the window.
  pub bottom: f32,
}

impl GridWindow {
  /// Indices of the albums in the window.
  #[must_use]
  pub fn cards(&self, count: usize) -> Range<usize> {
    self.rows.start * self.columns..(self.rows.end * self.columns).min(count)
  }
}

/// Window of `count` albums: the visible rows, one more on each side. A grid that fits the page is
/// built whole, whatever the offset kept from an earlier layout.
#[must_use]
pub fn grid_window(size: Size, count: usize, offset: f32) -> GridWindow {
  let (columns, side, overflow) = layout(size, count);
  let rows = count.div_ceil(columns);
  let pitch = row_pitch(side);
  let first_top = page::MAIN_TOP + metrics::GRID_PADDING_TOP - card::CARD_LIFT;
  // Same height as the one `layout` compares to the page; an offset beyond it is clamped, as the scrollable does.
  let content = page::MAIN_TOP + metrics::GRID_PADDING_TOP + rows as f32 * pitch
    - metrics::GRID_GAP
    + metrics::GRID_PADDING_BOTTOM
    + page::MAIN_BOTTOM;
  let offset = if overflow {
    offset.max(0.0).min((content - size.height).max(0.0))
  } else {
    0.0
  };
  let first = ((offset - first_top) / pitch).floor().max(0.0) as usize;
  let last = ((offset + size.height - first_top) / pitch).ceil().max(0.0) as usize;
  let start = first.saturating_sub(1).min(rows.saturating_sub(1));
  let end = last.saturating_add(1).min(rows).max((start + 1).min(rows));
  GridWindow {
    columns,
    side,
    overflow,
    rows: start..end,
    top: start as f32 * pitch,
    bottom: (rows - end) as f32 * pitch,
  }
}

fn hint<'a>(app: &App, roles: Roles, side: f32) -> Element<'a, Message> {
  container(
    text(
      app
        .i18n
        .t("No saved albums yet. Save albums from the album view."),
    )
    .size(metrics::HINT_TEXT)
    .color(roles.outline)
    .align_x(Horizontal::Center)
    .width(Fill),
  )
  .padding([metrics::HINT_PADDING_Y, 0.0])
  .width(side)
  .into()
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let page = responsive(move |size| {
    let albums = &app.data.saved_albums;
    let offset = app.ui.saved_albums_view.map_or(0.0, |view| view.offset);
    let window = grid_window(size, albums.len(), offset);
    let GridWindow {
      columns,
      side,
      overflow,
      ..
    } = window;
    let body: Element<'_, Message> = if albums.is_empty() {
      hint(app, roles, side)
    } else {
      let hovered = match app.ui.card_hover {
        Some((CardGrid::Saved, index)) => Some(index),
        _ => None,
      };
      let shown = window.cards(albums.len());
      let cards: Vec<Element<'_, Message>> = albums
        .iter()
        .enumerate()
        .skip(shown.start)
        .take(shown.len())
        .map(|(index, album)| {
          let sub: Vec<&str> = [
            album.kind.as_deref().unwrap_or("Album"),
            app.i18n.name(album.artist.as_deref().unwrap_or("")),
          ]
          .into_iter()
          .filter(|part| !part.is_empty())
          .collect();
          album_card(
            app,
            roles,
            AlbumCard {
              cover: album.cover.as_deref(),
              title: app
                .i18n
                .name(album.title.as_deref().unwrap_or_default())
                .to_string(),
              sub: sub.join(" \u{b7} "),
              side,
              hovered: hovered == Some(index),
              inset: (card::CARD_LIFT, 0.0),
              open: Message::Ui(UiMessage::OpenSavedAlbum(index)),
              play: None,
              list: Some(ListRef::Album(Box::new(album.clone()))),
              round: false,
              enter: Message::Ui(UiMessage::CardHover(CardGrid::Saved, index, true)),
              exit: Message::Ui(UiMessage::CardHover(CardGrid::Saved, index, false)),
            },
          )
        })
        .collect();
      // Keyed by the absolute row: the widget states (hover, focus) follow their card when the window moves.
      let mut cards = cards.into_iter();
      let mut built = Vec::new();
      for row in window.rows.clone() {
        let row_cards: Vec<_> = cards.by_ref().take(columns).collect();
        if row_cards.is_empty() {
          break;
        }
        built.push((
          row,
          Row::with_children(row_cards)
            .spacing(metrics::GRID_GAP)
            .into(),
        ));
      }
      let rows = keyed_column(built).spacing(metrics::GRID_GAP - card::CARD_LIFT);
      Column::new()
        .push(space().height(window.top))
        .push(rows)
        .push(space().height(window.bottom))
        .into()
    };
    let grid = Column::new()
      .push(body)
      .push(space().height(metrics::GRID_PADDING_BOTTOM))
      .padding(Padding {
        top: metrics::GRID_PADDING_TOP - card::CARD_LIFT,
        right: metrics::GRID_PADDING_SIDE,
        bottom: 0.0,
        left: metrics::GRID_PADDING_SIDE,
      })
      .width(Fill);
    main_page(roles, grid.into(), PAGE_ID, overflow)
      .on_scroll(|viewport| {
        Message::Ui(UiMessage::SavedAlbumsScrolled {
          offset: viewport.absolute_offset().y,
          width: viewport.bounds().width,
          height: viewport.bounds().height,
        })
      })
      .into()
  })
  .width(Fill)
  .height(Fill);
  // `on_scroll` is silent while the content fits: the sensor reports the size of the page in every case.
  sensor(page).on_show(resized).on_resize(resized).into()
}

fn resized(size: Size) -> Message {
  Message::Ui(UiMessage::SavedAlbumsResized {
    width: size.width,
    height: size.height,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::theme::tokens;

  /// 04d, 1920 x 1080: content from 291 to 1572 screen px, 6 columns of 206.3 CSS px.
  #[test]
  fn the_captured_window_has_six_columns_of_about_206_css_px() {
    let panel = (1572.0 - 291.0) - 2.0 * metrics::GRID_PADDING_SIDE;
    let (columns, side) = grid_columns(panel);
    assert_eq!(columns, 6);
    assert!((side / tokens::ZOOM - 206.3).abs() < 1.0, "{side}");
  }

  fn built_height(window: &GridWindow, side: f32) -> f32 {
    let shown = window.rows.len();
    let row = card_height(side) + card::CARD_LIFT;
    let gap = metrics::GRID_GAP - card::CARD_LIFT;
    window.top + window.bottom + shown as f32 * row + shown.saturating_sub(1) as f32 * gap
  }

  fn full_height(rows: usize, side: f32) -> f32 {
    if rows == 0 {
      return 0.0;
    }
    let row = card_height(side) + card::CARD_LIFT;
    let gap = metrics::GRID_GAP - card::CARD_LIFT;
    rows as f32 * row + (rows - 1) as f32 * gap
  }

  #[test]
  fn the_grid_window_keeps_the_total_height_at_every_position() {
    let size = Size::new(1318.0, 900.0);
    for count in [0, 1, 6, 7, 500] {
      let (columns, side, _) = layout(size, count);
      let rows = count.div_ceil(columns);
      let end = full_height(rows, side);
      for offset in [0.0, end / 2.0, end, end + 9000.0, -5.0, f32::NAN] {
        let window = grid_window(size, count, offset);
        assert!(window.rows.end <= rows);
        let diff = (built_height(&window, side) - end).abs();
        assert!(diff < 0.05, "count {count} offset {offset}: {diff}");
      }
    }
  }

  #[test]
  fn the_grid_window_covers_the_visible_rows_plus_one_on_each_side() {
    let size = Size::new(1318.0, 900.0);
    let (columns, side, _) = layout(size, 500);
    let pitch = card_height(side) + metrics::GRID_GAP;
    let window = grid_window(size, 500, 40.0 * pitch);
    assert!(
      window.rows.start <= 39 && window.rows.end >= 41,
      "{:?}",
      window.rows
    );
    assert!(window.rows.len() < 12, "{:?}", window.rows);
    let cards = window.cards(500);
    assert_eq!(cards.start, window.rows.start * columns);
    assert!(cards.end <= 500);
    assert_eq!(grid_window(size, 500, 0.0).rows.start, 0);
    assert_eq!(
      grid_window(size, 500, 1.0e9).rows.end,
      500usize.div_ceil(columns)
    );
  }

  #[test]
  fn a_grid_that_fits_the_page_is_built_whole_whatever_the_stale_offset() {
    let size = Size::new(1318.0, 900.0);
    let window = grid_window(size, 6, 4000.0);
    assert_eq!(window.rows, 0..1);
    assert_eq!((window.top, window.bottom), (0.0, 0.0));
  }

  #[test]
  fn an_offset_beyond_the_content_still_builds_the_visible_rows() {
    let size = Size::new(1318.0, 900.0);
    let (columns, _, _) = layout(size, 500);
    let window = grid_window(size, 500, 1.0e9);
    assert_eq!(window.rows.end, 500usize.div_ceil(columns));
    assert!(window.rows.len() > 3, "{:?}", window.rows);
    assert!(window.rows.len() < 12, "{:?}", window.rows);
  }

  #[test]
  fn a_narrow_panel_keeps_one_column() {
    assert_eq!(grid_columns(10.0).0, 1);
  }

  #[test]
  fn the_columns_fill_the_width_between_the_gaps() {
    let (columns, side) = grid_columns(900.0);
    let used = columns as f32 * side + (columns - 1) as f32 * metrics::GRID_GAP;
    assert!((used - 900.0).abs() < 0.01);
    assert!(side >= metrics::GRID_MIN);
  }

  #[test]
  fn the_scrollbar_only_appears_when_the_grid_is_taller_than_the_page() {
    let size = Size::new(1318.0, 900.0);
    assert!(!layout(size, 0).2);
    assert!(!layout(size, 6).2);
    assert!(layout(size, 60).2);
  }
}
