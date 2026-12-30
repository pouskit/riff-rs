//! Page of a mood or of a genre: a row of playlists per part.

use super::common::action_pill;
use super::explore::{
  HEAD, STRIP, content_width, covers_of, near, opened, page, page_size, placeholder, playlist_card,
  waiting,
};
use super::home::{self, Roles};
use super::search::{albums_strip, strip_window};
use crate::app::{App, Message};
use crate::explore::ExploreMessage;
use crate::theme::tokens::home as metrics;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{CardGrid, UiMessage};
use iced::widget::text::Wrapping;
use iced::widget::{Column, column, container, responsive, row, text};
use iced::{Element, Fill, Size};

pub const PAGE_ID: &str = "page-mood";

/// Back button and title of the page.
const HEADER: f32 = tokens::css(44.0);
const FIRST: f32 = metrics::MAIN_TOP + metrics::HOME_SIDE + HEADER + metrics::SECTION_GAP;

/// Which rows are near the screen of a page of `size`.
fn near_rows(app: &App, size: Size) -> Vec<bool> {
  let heights = std::iter::repeat_n(HEAD + STRIP, app.ui.mood.rows.len());
  near(heights, FIRST, app.ui.explore.offset, size.height)
}

/// Pictures of the cards near the screen.
#[must_use]
pub fn cover_urls(app: &App) -> Vec<String> {
  let size = page_size(app);
  let width = content_width(size.width);
  let mood = &app.ui.mood;
  mood
    .rows
    .iter()
    .zip(&mood.strips)
    .zip(near_rows(app, size))
    .filter(|(_, near)| *near)
    .flat_map(|((row, offset), _)| {
      let (shown, _, _) = strip_window(row.playlists.len(), *offset, width);
      covers_of(&row.playlists[shown])
    })
    .collect()
}

fn header<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  let back = action_pill(
    roles,
    app.i18n.t("Back"),
    icons::ARTIST_BACK,
    false,
    Some(Message::Back),
  );
  row![
    back,
    text(app.ui.mood.title.as_str())
      .size(tokens::css(28.0))
      .font(fonts::BOLD)
      .color(roles.on_surface)
      .wrapping(Wrapping::None),
  ]
  .spacing(tokens::css(16.0))
  .align_y(iced::Center)
  .height(HEADER)
  .clip(true)
  .into()
}

fn playlists<'a>(app: &'a App, roles: Roles, index: usize, near: bool) -> Element<'a, Message> {
  let found = &app.ui.mood.rows[index];
  let strip = albums_strip(
    app,
    roles,
    format!("mood-{index}"),
    found.playlists.len(),
    app.ui.mood.strips.get(index).copied().unwrap_or(0.0),
    move |offset| {
      Message::Ui(UiMessage::Explore(ExploreMessage::MoodStripScrolled(
        index, offset,
      )))
    },
    move |range| {
      range
        .map(|at| {
          if near {
            let grid = CardGrid::Mood(index);
            playlist_card(app, roles, grid, at, &found.playlists[at])
          } else {
            placeholder()
          }
        })
        .collect()
    },
  );
  home::section(
    roles,
    icons::QUEUE_MUSIC,
    found.title.clone(),
    None,
    strip,
    false,
  )
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  opened(
    app,
    responsive(move |size| {
      let mood = &app.ui.mood;
      let mut content: Column<'_, Message> =
        column![header(app, roles)].spacing(metrics::SECTION_GAP);
      if mood.loading || mood.error.is_some() {
        let state = waiting(app, roles, mood.error.as_deref());
        content = content.push(container(state).height(STRIP));
      }
      for (index, near) in near_rows(app, size).into_iter().enumerate() {
        content = content.push(
          container(playlists(app, roles, index, near))
            .width(Fill)
            .height(HEAD + STRIP),
        );
      }
      page(roles, PAGE_ID, content)
    })
    .width(Fill)
    .height(Fill)
    .into(),
  )
}
