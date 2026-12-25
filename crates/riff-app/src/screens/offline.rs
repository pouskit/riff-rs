//! Marks of the offline lists: the button of a list header and the mark of a track row.

use super::home::Roles;
use super::right_panel::{ellipsize, text_width};
use crate::app::{App, Message};
use crate::offline::{Mark, OfflineMessage};
use crate::screens::chrome::tip;
use crate::theme::tokens::css;
use crate::theme::{fonts, icons};
use crate::ui::ListRef;
use crate::ui_ids::named;
use crate::widgets::focus::focusable;
use iced::alignment::Vertical;
use iced::widget::{button, container, row, space, text};
use iced::{Background, Border, Color, Element, Length};

pub(super) const BUTTON_HEIGHT: f32 = css(24.0);
const BUTTON_TEXT: f32 = css(12.5);
const BUTTON_ICON: f32 = 14.0;
const BUTTON_GAP: f32 = css(6.0);
const BUTTON_PADDING: f32 = css(10.0);
const MARK_SIZE: f32 = 14.0;
/// Alpha of a disabled button and of a track still waited for.
const DIMMED: f32 = 0.38;

/// "Available offline" of a playlist or of the liked tracks, `room` wide at most: it fills once everything is saved.
pub(super) fn header_button<'a>(
  app: &App,
  roles: Roles,
  list: ListRef,
  room: f32,
) -> Element<'a, Message> {
  let status = app.offline_status(&list);
  let spare = room - 2.0 * BUTTON_PADDING - BUTTON_ICON - BUTTON_GAP;
  let full = app.offline_label(status);
  let label = ellipsize(&full, BUTTON_TEXT, fonts::MEDIUM, spare);
  // In a narrow window, the pointer gives the words that were cut.
  let cut = label != full;
  let content = row![
    icons::glyph_px(icons::DOWNLOAD, BUTTON_ICON),
    text(label)
      .size(BUTTON_TEXT)
      .font(fonts::MEDIUM)
      .wrapping(text::Wrapping::None),
  ]
  .spacing(BUTTON_GAP)
  .align_y(Vertical::Center);
  let message = (status.on || status.total > 0)
    .then(|| Message::Offline(OfflineMessage::Toggle(Box::new(list))));
  let filled = status.complete();
  let on = status.on;
  let widget = button(
    container(content)
      .height(Length::Fill)
      .align_y(Vertical::Center),
  )
  .padding([0.0, BUTTON_PADDING])
  .height(BUTTON_HEIGHT)
  .on_press_maybe(message.clone())
  .style(move |_, state| {
    let hovered = matches!(state, button::Status::Hovered | button::Status::Pressed);
    let (fill, ink, edge) = if filled {
      (roles.primary, roles.on_primary, roles.primary)
    } else if on {
      (roles.high, roles.primary, roles.primary)
    } else {
      (Color::TRANSPARENT, roles.variant, roles.outline)
    };
    let fill = if hovered && !filled {
      roles.highest
    } else {
      fill
    };
    let dim = |color: Color| {
      if state == button::Status::Disabled {
        color.scale_alpha(DIMMED)
      } else {
        color
      }
    };
    button::Style {
      background: Some(Background::Color(fill)),
      text_color: dim(ink),
      border: Border {
        color: dim(edge),
        width: 1.0,
        radius: (BUTTON_HEIGHT / 2.0).into(),
      },
      ..button::Style::default()
    }
  });
  let widget: Element<'a, Message> = match message {
    Some(message) => focusable(widget)
      .on_activate(Some(message))
      .radius(BUTTON_HEIGHT / 2.0)
      .into(),
    None => widget.into(),
  };
  let widget = if cut { tip(widget, full) } else { widget };
  named("list-offline", widget)
}

/// Mark of a row, just before its duration. `None`: the place is kept, empty.
pub(super) fn row_mark<'a>(app: &App, ink: Roles, mark: Option<Mark>) -> Element<'a, Message> {
  let Some(mark) = mark else {
    return space().width(MARK_SIZE).into();
  };
  let color = match mark {
    Mark::Saved => ink.primary,
    Mark::Waiting => ink.outline.scale_alpha(DIMMED),
    Mark::Missed(_) => {
      let error = &app.theme.scheme.error;
      Color::from_rgb8(error.red, error.green, error.blue)
    }
  };
  let icon = container(icons::glyph_px(icons::DOWNLOAD, MARK_SIZE))
    .center_x(MARK_SIZE)
    .style(move |_| container::Style::default().color(color));
  match mark {
    Mark::Missed(reason) => tip(icon.into(), app.i18n.t(reason.text())),
    _ => icon.into(),
  }
}
