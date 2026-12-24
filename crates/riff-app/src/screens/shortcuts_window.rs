//! "Keyboard shortcuts" window, drawn from `shortcuts::GROUPS`.

use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::shortcuts::{Entry, GROUPS, Group, Handler, MOD, is_refused};
use crate::theme::fonts;
use crate::ui::UiMessage;
use crate::widgets::button::text_button;
use iced::alignment::Vertical;
use iced::widget::{Column, column, container, row, scrollable, space, text};
use iced::{Border, Element, Fill, Theme};

const WIDE: f32 = 820.0;
const NARROW: f32 = 420.0;
/// Margin kept on each side of the card in a narrow window.
const MARGIN: f32 = 24.0;
/// Height of the window taken by everything but the list: title bar, margins, title and "Close" button.
const AROUND: f32 = 204.0;
/// Least height of the scrolled list, in a tiny window.
const LEAST: f32 = 96.0;

fn window_size(app: &App) -> iced::Size {
  app.window.size.unwrap_or(DEFAULT_WINDOW)
}

fn two_columns(app: &App) -> bool {
  window_size(app).width >= WIDE + 2.0 * MARGIN
}

/// Width of the card.
pub(super) fn width(app: &App) -> f32 {
  if two_columns(app) { WIDE } else { NARROW }
}

pub(super) fn body(app: &App) -> Element<'_, Message> {
  let groups = |groups: &[&'static Group]| {
    Column::with_children(groups.iter().map(|shown| group(app, shown)))
      .spacing(16)
      .width(Fill)
  };
  let list: Element<'_, Message> = if two_columns(app) {
    let (left, right) = GROUPS.split_at(1);
    row![groups(left), groups(right)].spacing(32).into()
  } else {
    groups(GROUPS).into()
  };
  column![
    container(scrollable(container(list).padding([0, 12])))
      .max_height((window_size(app).height - AROUND).max(LEAST)),
    row![
      space().width(Fill),
      text_button(
        app.i18n.t("Close"),
        Some(Message::Ui(UiMessage::ModalClose))
      )
    ],
  ]
  .spacing(12)
  .into()
}

fn group<'a>(app: &'a App, group: &'static Group) -> Element<'a, Message> {
  column![
    text(app.i18n.t(group.title))
      .size(14)
      .font(fonts::BOLD)
      .style(text::primary),
    Column::with_children(group.entries.iter().map(|shown| line(app, shown))),
  ]
  .spacing(4)
  .into()
}

fn line<'a>(app: &'a App, entry: &'static Entry) -> Element<'a, Message> {
  let mut label = app.i18n.t(entry.label);
  if let Handler::Global(command) = entry.handler
    && is_refused(command)
  {
    label = format!(
      "{label} ({})",
      app.i18n.t("already used by another program")
    );
  }
  let keys = app.i18n.t(entry.keys).replace("{mod}", MOD);
  row![
    text(label).size(13).width(Fill),
    container(text(keys).size(12))
      .padding([1, 8])
      .style(keycap_style),
  ]
  .spacing(8)
  .padding([2, 0])
  .align_y(Vertical::Center)
  .into()
}

fn keycap_style(theme: &Theme) -> container::Style {
  let palette = theme.extended_palette();
  container::Style::default().border(Border {
    color: palette.background.base.text.scale_alpha(0.2),
    width: 1.0,
    radius: 6.0.into(),
  })
}
