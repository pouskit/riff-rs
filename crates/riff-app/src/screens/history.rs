//! "History" view `#view-history` of Riff 44.1.1 (`index.html:696-704`, `app.js:12462-12465`,
//! `styles.css:1483-1493`, `3323-3340`): the title and subtitle are hidden (`styles.css:1483-1488`),
//! the header only keeps the right-aligned buttons ("Your listening", "Clear history"), then the list of listened
//! tracks. The page scrolls as one block. See [`tokens::history_view`].

use super::Screen;
use super::common::{action_width, list_actions_fit, list_actions_shown, main_page, track_row};
use super::home::Roles;
use super::library::{hint, outline_style};
use crate::app::{App, Message};
use crate::theme::tokens::history_view as metrics;
use crate::theme::tokens::home as page;
use crate::theme::tokens::local as button_metrics;
use crate::theme::tokens::track_row::PITCH;
use crate::theme::{fonts, tokens};
use crate::ui::{ListId, ListRef, UiMessage};
use crate::widgets::focus::focusable;
use iced::alignment::Vertical;
use iced::widget::{Column, button, container, responsive, row, space, text};
use iced::{Element, Fill, Padding};

const PAGE_ID: &str = "list-history";

/// Offset of the list in the scrolling page: padding, header and margin under the header.
#[must_use]
pub fn list_top() -> f32 {
  page::MAIN_TOP + metrics::HEADER_HEIGHT + metrics::HEADER_MARGIN
}

/// `.btn-outline-pill` without icon, as tall as the header (`#btn-clear-history`).
pub(super) fn outline_button<'a>(
  app: &App,
  roles: Roles,
  label: &str,
  message: Message,
) -> Element<'a, Message> {
  let widget = button(
    container(
      text(app.i18n.t(label))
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
    let shown = app.data.history.len();
    // These two buttons have no icon.
    let icon = button_metrics::BUTTON_ICON + button_metrics::BUTTON_GAP;
    let shown_actions = list_actions_fit(
      app,
      size.width - page::MAIN_LEFT - page::MAIN_RIGHT - page::SCROLLBAR,
      button_metrics::LIST_BUTTONS_GAP,
      action_width(app, "Your listening", false) + action_width(app, "Clear history", false)
        - 2.0 * icon
        + 3.0 * button_metrics::BUTTON_GAP,
    );
    let actions = list_actions_shown(
      app,
      roles,
      ListRef::History,
      shown > 0,
      Vec::new(),
      shown_actions,
    );
    let header = row![
      actions.spacing(button_metrics::LIST_BUTTONS_GAP),
      space().width(Fill),
      outline_button(
        app,
        roles,
        "Your listening",
        Message::Navigate(Screen::Listening)
      ),
      outline_button(
        app,
        roles,
        "Clear history",
        Message::Ui(UiMessage::ClearHistory)
      )
    ]
    .spacing(button_metrics::BUTTON_GAP)
    .align_y(Vertical::Center);
    let mut page = Column::new()
      .width(Fill)
      .push(header)
      .push(space().height(metrics::HEADER_MARGIN));
    // `renderTracks`: the `history` context has no message of its own, `app.js:11436-11444`.
    page = page.push(if shown == 0 {
      hint(app, roles, "No tracks to show")
    } else {
      crate::list_keys::keyed(
        app,
        ListId::History,
        app
          .ui
          .list(ListId::History)
          .window(shown, move |index| track_row(app, ListId::History, index)),
      )
      .into()
    });
    let content_height = list_top() + shown as f32 * PITCH + page::MAIN_BOTTOM;
    main_page(roles, page.into(), PAGE_ID, content_height > size.height)
      .on_scroll(|viewport| {
        Message::Ui(UiMessage::HistoryScrolled(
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

  /// 10, 1920 x 1080: the button covers 119 to 156 px, the first row (center at 202 px) starts around 171 px, the page at 97 px.
  #[test]
  fn the_list_starts_under_the_clear_button() {
    assert!((list_top() + 97.0 - 171.0).abs() < 2.0, "{}", list_top());
  }
}
