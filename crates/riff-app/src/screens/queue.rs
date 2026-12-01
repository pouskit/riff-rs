//! "Playback queue" view `#view-queue` of Riff 44.1.1 (`index.html:706-715`, `app.js:12514-12560`,
//! `styles.css:1483-1493`, `3323-3340`): the title is hidden (`styles.css:1483-1488`), the header only keeps
//! the right-aligned "Clear queue" button, then the list of queue tracks (remove button
//! added by `track_row`). The page scrolls as one block. See [`tokens::queue`].

use super::common::{main_page, track_row};
use super::home::Roles;
use super::library::{hint, outline_style};
use crate::app::{App, Message};
use crate::theme::tokens::home as page;
use crate::theme::tokens::local as button_metrics;
use crate::theme::tokens::queue as metrics;
use crate::theme::tokens::track_row::PITCH;
use crate::theme::{fonts, tokens};
use crate::ui::{ListId, UiMessage};
use crate::widgets::focus::focusable;
use iced::alignment::Vertical;
use iced::widget::{Column, button, container, responsive, row, space, text};
use iced::{Element, Fill, Padding};

const PAGE_ID: &str = "list-queue";

/// Offset of the list in the scrolling page: padding, header and margin under the header.
#[must_use]
pub fn list_top() -> f32 {
  page::MAIN_TOP + metrics::HEADER_HEIGHT + metrics::HEADER_MARGIN
}

/// `#btn-clear-queue`: `.btn-outline-pill` without icon.
fn clear_button<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let message = Message::Ui(UiMessage::ClearQueue);
  let widget = button(
    container(
      text(app.i18n.t("Clear queue"))
        .size(button_metrics::BUTTON_TEXT)
        .font(fonts::MEDIUM),
    )
    .height(Fill)
    .align_y(Vertical::Center),
  )
  .padding(
    Padding::ZERO
      .left(button_metrics::OUTLINE_PADDING_X)
      .right(button_metrics::OUTLINE_PADDING_X),
  )
  .height(metrics::HEADER_HEIGHT)
  .on_press(message.clone())
  .style(outline_style(roles));
  focusable(widget)
    .on_activate(Some(message))
    .radius(tokens::css(18.0))
    .into()
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  responsive(move |size| {
    let shown = app.player.queue.len();
    let header = row![space().width(Fill), clear_button(app, roles)].align_y(Vertical::Center);
    let mut page = Column::new()
      .width(Fill)
      .push(header)
      .push(space().height(metrics::HEADER_MARGIN));
    // `renderTracks(…, 'queue')`: the `queue` context has no message of its own, `app.js:11436-11444`.
    page = page.push(if shown == 0 {
      hint(app, roles, "No tracks to show")
    } else {
      app
        .ui
        .list(ListId::Queue)
        .window(shown, move |index| track_row(app, ListId::Queue, index))
    });
    let content_height = list_top() + shown as f32 * PITCH + page::MAIN_BOTTOM;
    main_page(roles, page.into(), PAGE_ID, content_height > size.height)
      .on_scroll(|viewport| {
        Message::Ui(UiMessage::QueueScrolled(
          viewport.absolute_offset().y,
          viewport.bounds().height,
        ))
      })
      .into()
  })
  .width(Fill)
  .height(Fill)
  .into()
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Same header as "History" (`styles.css:1483-1493`): 40 px button then 16 px margin.
  #[test]
  fn the_list_starts_under_the_clear_button() {
    assert!((list_top() - crate::screens::history::list_top()).abs() < 0.01);
  }
}
