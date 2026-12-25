//! "Playlists" screen: list of playlists.

use super::common::{
  CARD_WIDTH, Card, card_with_context, empty_hint, list_context, playlist_cover_url, title_line,
  wrap_cards,
};
use crate::app::{App, Message};
use crate::rule_lists::RulesMessage;
use crate::theme::tokens;
use crate::ui::{ListRef, UiMessage};
use crate::ui_ids::named;
use crate::widgets::button::{filled, tonal};
use iced::widget::{column, row, scrollable, sensor};
use iced::{Element, Fill, Size};
use std::ops::Range;

/// Playlists asked for before the page has reported its size.
pub const INITIAL_WANTED: usize = 48;

/// Gap of the wrapped row (`common::wrap_cards`).
const CARD_GAP: f32 = 4.0;
/// Default line height of iced text, relative to the font size.
const LINE_HEIGHT: f32 = 1.3;

/// Cards per line of a page `width` wide.
fn columns(width: f32) -> usize {
  (((width + CARD_GAP) / (CARD_WIDTH + CARD_GAP)).floor() as usize).max(1)
}

/// Vertical step between two lines of cards: padding, cover, title, subtitle and the gaps of the card body.
fn row_pitch() -> f32 {
  let body = (CARD_WIDTH - 16.0)
    + 2.0 * CARD_GAP
    + (tokens::text::CARD_TITLE + tokens::text::SUBTITLE) * LINE_HEIGHT;
  16.0 + body + CARD_GAP
}

/// Cards whose cover is wanted for a page of `size` scrolled by `offset`: the visible lines, one more on
/// each side. An offset beyond the content is clamped, as the scrollable does.
#[must_use]
pub fn visible_cards(size: Size, count: usize, offset: f32) -> Range<usize> {
  let columns = columns(size.width);
  let lines = count.div_ceil(columns);
  let pitch = row_pitch();
  let content = (lines as f32 * pitch - CARD_GAP).max(0.0);
  let offset = offset.max(0.0).min((content - size.height).max(0.0));
  let first = (offset / pitch).floor() as usize;
  let last = ((offset + size.height) / pitch).ceil() as usize;
  let start = first.saturating_sub(1).min(lines.saturating_sub(1));
  let end = last.saturating_add(1).min(lines).max(start);
  start * columns..(end * columns).min(count)
}

fn resized(size: Size) -> Message {
  Message::Ui(UiMessage::PlaylistsResized {
    width: size.width,
    height: size.height,
  })
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let lists = &app.data.playlists;
  let header = row![
    title_line(
      app.i18n.t("Playlists"),
      app
        .i18n
        .count(lists.len(), "1 playlist", "{count} playlists")
    ),
    named(
      "playlists-create",
      filled(
        app.i18n.t("Create playlist"),
        Some(Message::Ui(UiMessage::NewPlaylist))
      )
    ),
    named(
      "playlists-smart",
      tonal(
        app.i18n.t("Smart playlist"),
        Some(Message::Ui(UiMessage::Rules(RulesMessage::New)))
      )
    ),
  ]
  .spacing(8);
  let body = if lists.is_empty() {
    empty_hint(app, "No playlists yet")
  } else {
    let cards = lists.iter().filter_map(|playlist| {
      let id = playlist.id.clone()?;
      let count = playlist.tracks.len();
      let list = ListRef::Playlist(id.clone());
      Some(card_with_context(
        app,
        Card {
          cover: playlist_cover_url(playlist),
          title: playlist
            .name
            .clone()
            .unwrap_or_else(|| app.i18n.t("untitled")),
          sub: app.i18n.count(count, "1 track", "{count} tracks"),
          round: false,
          message: Message::Ui(UiMessage::OpenPlaylist(id)),
        },
        list_context(list),
      ))
    });
    let page = scrollable(wrap_cards(cards.collect()))
      .on_scroll(|viewport| {
        Message::Ui(UiMessage::PlaylistsScrolled {
          offset: viewport.absolute_offset().y,
          width: viewport.bounds().width,
          height: viewport.bounds().height,
        })
      })
      .height(Fill);
    // `on_scroll` is silent while the content fits: the sensor reports the size of the page in every case.
    sensor(page).on_show(resized).on_resize(resized).into()
  };
  column![header, body]
    .spacing(12)
    .padding(24)
    .width(Fill)
    .height(Fill)
    .into()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_window_covers_the_visible_rows_plus_one_on_each_side() {
    let size = Size::new(1000.0, 600.0);
    let columns = columns(size.width);
    let pitch = row_pitch();
    let window = visible_cards(size, 600, 50.0 * pitch);
    assert!(window.start <= 49 * columns, "{window:?}");
    assert!(window.end >= 51 * columns, "{window:?}");
    assert!(window.len() < 14 * columns, "{window:?}");
    assert_eq!(window.start % columns, 0);
  }

  #[test]
  fn an_offset_beyond_the_content_shows_the_last_rows() {
    let size = Size::new(1000.0, 600.0);
    let columns = columns(size.width);
    let window = visible_cards(size, 600, 1.0e9);
    assert_eq!(window.end, 600);
    assert!(window.len() > 3 * columns, "{window:?}");
    assert!(window.len() < 14 * columns, "{window:?}");
  }

  #[test]
  fn the_window_stays_inside_the_cards_at_any_offset() {
    let size = Size::new(1000.0, 600.0);
    for count in [0, 1, 5, 6, 7, 600] {
      for offset in [0.0, 300.0, 1.0e9, -5.0, f32::NAN] {
        let window = visible_cards(size, count, offset);
        assert!(
          window.end <= count && window.start <= window.end,
          "{count} {offset}: {window:?}"
        );
      }
    }
    assert_eq!(visible_cards(size, 0, 0.0), 0..0);
  }

  #[test]
  fn a_page_that_fits_every_card_asks_for_all_of_them() {
    assert_eq!(visible_cards(Size::new(1000.0, 600.0), 7, 800.0), 0..7);
  }

  #[test]
  fn a_narrow_page_keeps_one_column() {
    assert_eq!(columns(10.0), 1);
  }
}
