//! Home card that asks a new listener for a few artists.

use super::chrome::{tip, tips};
use super::home::{Roles, card_background, flat, icon_pill, loaded, primary_pill_style};
use super::right_panel::ellipsize;
use crate::app::{App, Message};
use crate::starter::{FIELD_ID, StarterSearch};
use crate::theme::tokens::home as metrics;
use crate::theme::tokens::local as field;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{ArtistHit, UiMessage};
use crate::ui_ids::{named, named_key};
use crate::widgets::button::outline;
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::Wrapping;
use iced::widget::text_input::{self, Status as InputStatus};
use iced::widget::{Column, Row, button, column, container, row, text};
use iced::{Background, Border, Color, Element, Font, Length, Padding, Theme, border};

/// Above the other sections of the home, for as long as [`App::starter_card_shown`].
#[must_use]
pub fn card(app: &App) -> Option<Element<'_, Message>> {
  if !app.starter_card_shown() {
    return None;
  }
  let roles = Roles::of(app);
  let header = row![
    column![
      text(app.i18n.t("Pick 3 artists you like"))
        .size(metrics::PROMO_TITLE)
        .font(fonts::BOLD),
      text(
        app
          .i18n
          .t("Riff fills “For you” with their radios and artists like them.")
      )
      .size(metrics::PROMO_SUB)
      .color(roles.outline),
    ]
    .spacing(metrics::PROMO_TEXT_GAP)
    .width(Length::Fill),
    named(
      "starter-close",
      tip(
        icon_pill(
          roles,
          icons::CLOSE,
          metrics::PROMO_CLOSE_ICON,
          metrics::PROMO_CLOSE,
          ui(UiMessage::StarterDismiss),
        ),
        app.i18n.t(tips::CLOSE),
      )
    ),
  ]
  .spacing(metrics::PROMO_GAP);
  let picked = app.starter_picked();
  let pills = picked
    .iter()
    .enumerate()
    .map(|(index, artist)| pill(app, roles, index, &artist.name, artist.avatar.as_deref()));
  let create = create_button(app, roles, !picked.is_empty());
  let content = Column::new()
    .push(header)
    .push(search_field(app, roles))
    .push(results(app, roles))
    .push(
      Row::with_children(pills)
        .push(create)
        .spacing(metrics::PROMO_ICON_GAP)
        .align_y(Vertical::Center)
        .wrap()
        .vertical_spacing(metrics::PROMO_ICON_GAP),
    )
    .spacing(metrics::STARTER_GAP);
  let background = card_background(app, roles);
  Some(
    container(content)
      .padding(Padding::from([
        metrics::PROMO_PADDING_Y,
        metrics::PROMO_PADDING_X,
      ]))
      .width(Length::Fill)
      .style(move |_| {
        container::Style::default()
          .background(background)
          .color(roles.on_surface)
          .border(border::rounded(metrics::PROMO_RADIUS))
      })
      .into(),
  )
}

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

/// The field and its button: a search is asked on Enter or on the button only. Inert with three artists picked.
fn search_field<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  let open = !app.starter_full();
  let input = iced::widget::text_input(
    &app.i18n.t("Search for an artist"),
    &app.ui.home.starter.query,
  )
  .id(FIELD_ID)
  .on_input_maybe(open.then_some(|text| ui(UiMessage::StarterInput(text))))
  .on_submit_maybe(open.then(|| ui(UiMessage::StarterSearch)))
  .size(field::SEARCH_TEXT)
  .padding(Padding::from([
    metrics::STARTER_FIELD_PADDING_Y,
    field::SEARCH_PADDING_X,
  ]))
  .style(field_style(roles));
  let search = open.then(|| {
    named(
      "starter-search",
      tip(
        icon_pill(
          roles,
          icons::SEARCH,
          field::SEARCH_ICON,
          metrics::PROMO_CLOSE,
          ui(UiMessage::StarterSearch),
        ),
        app.i18n.t("Search"),
      ),
    )
  });
  // The limit is on the whole line: a filling child of a row takes its share whatever its own limit.
  container(
    Row::new()
      .push(input)
      .push(search)
      .spacing(metrics::PROMO_ICON_GAP)
      .align_y(Vertical::Center),
  )
  .max_width(metrics::STARTER_FIELD_WIDTH)
  .into()
}

fn field_style(roles: Roles) -> impl Fn(&Theme, InputStatus) -> text_input::Style {
  move |theme, status| text_input::Style {
    background: Background::Color(if matches!(status, InputStatus::Focused { .. }) {
      roles.highest
    } else {
      roles.high
    }),
    border: Border {
      radius: tokens::radius::FULL.into(),
      width: 0.0,
      color: Color::TRANSPARENT,
    },
    icon: roles.on_surface,
    placeholder: roles.outline,
    value: roles.on_surface,
    selection: theme.extended_palette().primary.weak.color,
  }
}

/// What the search gave, or where it stands.
fn results<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  let state = &app.ui.home.starter;
  let status = match state.search {
    StarterSearch::Searching => Some("Searching..."),
    StarterSearch::Empty => Some("No artist found"),
    StarterSearch::Failed => Some("Failed to load search results"),
    StarterSearch::Idle => None,
  };
  if let Some(status) = status {
    return Some(
      text(app.i18n.t(status))
        .size(metrics::PROMO_SUB)
        .color(roles.outline)
        .into(),
    );
  }
  if state.results.is_empty() {
    return None;
  }
  let cells = state
    .results
    .iter()
    .enumerate()
    .map(|(index, hit)| result(app, roles, index, hit));
  Some(
    Row::with_children(cells)
      .spacing(metrics::PROMO_ICON_GAP)
      .wrap()
      .into(),
  )
}

fn avatar<'a>(app: &App, roles: Roles, url: Option<&str>, side: f32) -> Element<'a, Message> {
  let round = border::Radius::from(side / 2.0);
  url
    .and_then(|url| loaded(app, url, side, side, round))
    .unwrap_or_else(|| flat(side, side, roles.highest, round, None))
}

/// A name on one line, whole in a tooltip when cut.
fn name<'a>(whole: &str, font: Font, width: f32) -> Element<'a, Message> {
  let shown = ellipsize(whole, metrics::PROMO_SUB, font, width);
  let cut = shown != whole;
  let line = text(shown)
    .size(metrics::PROMO_SUB)
    .font(font)
    .wrapping(Wrapping::None)
    .into();
  if cut {
    tip(line, whole.to_string())
  } else {
    line
  }
}

/// One artist found: a round picture over their name.
fn result<'a>(app: &App, roles: Roles, index: usize, hit: &ArtistHit) -> Element<'a, Message> {
  let message = ui(UiMessage::StarterPick(index));
  let label = name(&hit.name, fonts::MEDIUM, metrics::STARTER_RESULT_WIDTH);
  let cell = column![
    avatar(app, roles, hit.avatar.as_deref(), metrics::STARTER_AVATAR),
    label,
  ]
  .spacing(metrics::PROMO_ICON_GAP)
  .width(metrics::STARTER_RESULT_WIDTH)
  .align_x(Horizontal::Center);
  let radius = tokens::radius::M;
  let widget = button(cell)
    .padding(metrics::STARTER_RESULT_PADDING)
    .style(move |theme: &Theme, status| {
      let over = matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: over.then_some(Background::Color(roles.highest)),
        text_color: roles.on_surface,
        border: if over {
          outline(theme, status, radius)
        } else {
          border::rounded(radius)
        },
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  focusable(widget)
    .ripple(&hit.id, roles.variant, radius)
    .on_activate(Some(message))
    .radius(radius)
    .into()
}

/// A picked artist, with its cross.
fn pill<'a>(
  app: &'a App,
  roles: Roles,
  index: usize,
  artist: &str,
  url: Option<&str>,
) -> Element<'a, Message> {
  let remove = named_key(
    "starter-remove",
    &index,
    tip(
      icon_pill(
        roles,
        icons::CLOSE,
        metrics::STARTER_REMOVE_ICON,
        metrics::STARTER_PILL_AVATAR,
        ui(UiMessage::StarterRemove(index)),
      ),
      app.i18n.t("Remove"),
    ),
  );
  let content = row![
    avatar(app, roles, url, metrics::STARTER_PILL_AVATAR),
    self::name(artist, fonts::SEMIBOLD, metrics::STARTER_PILL_NAME),
    remove,
  ]
  .spacing(metrics::PROMO_ICON_GAP)
  .align_y(Vertical::Center);
  container(content)
    .padding(metrics::STARTER_RESULT_PADDING / 2.0)
    .style(move |_| {
      container::Style::default()
        .background(roles.high)
        .border(border::rounded(tokens::radius::FULL))
    })
    .into()
}

fn create_button<'a>(app: &App, roles: Roles, ready: bool) -> Element<'a, Message> {
  let message = ui(UiMessage::StarterCreate);
  let style = primary_pill_style(roles);
  let widget = button(
    text(app.i18n.t("Create my mixes"))
      .size(metrics::PROMO_BUTTON_TEXT)
      .font(fonts::MEDIUM),
  )
  .padding(Padding::from([
    metrics::PROMO_BUTTON_PADDING_Y,
    metrics::PROMO_BUTTON_PADDING_X,
  ]))
  .style(move |theme, status| {
    if status == button::Status::Disabled {
      button::Style {
        background: Some(Background::Color(roles.high)),
        text_color: roles.outline,
        border: border::rounded(tokens::radius::FULL),
        ..button::Style::default()
      }
    } else {
      style(theme, status)
    }
  })
  .on_press_maybe(ready.then(|| message.clone()));
  // Not in the tab order while it does nothing.
  if !ready {
    return widget.into();
  }
  focusable(widget)
    .ripple("Create my mixes", roles.on_primary, tokens::css(18.0))
    .on_activate(Some(message))
    .radius(tokens::css(18.0))
    .into()
}
