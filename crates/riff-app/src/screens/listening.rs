//! "Your listening": minutes, listens, top tracks and top artists of a period. Opened from the history. Everything
//! shown was computed by `App::refresh_listening`. The page scrolls as one block.

use super::chrome::{tip, tips};
use super::common::{main_page, track_row};
use super::history::outline_button;
use super::home::{Roles, icon_pill};
use super::library::hint;
use super::right_panel::ellipsize;
use super::search::filter_chip;
use crate::app::{App, Message};
use crate::listen_months::Period;
use crate::share_card::window::ShareMessage;
use crate::theme::tokens;
use crate::theme::tokens::album_detail as detail;
use crate::theme::tokens::home as page;
use crate::theme::tokens::track_row as metrics;
use crate::theme::{fonts, icons};
use crate::ui::{ListId, UiMessage};
use crate::ui_ids::named;
use crate::widgets::dialog::Dialog;
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Column, Row, button, column, container, responsive, row, space, text};
use iced::{Background, Color, Element, Fill, FillPortion, border};

pub(crate) const PAGE_ID: &str = "view-listening";
/// Narrower than this, the artists go under the tracks.
const TWO_COLUMNS_MIN: f32 = 760.0;
/// Back button, period chips and figures: only used to know whether the page overflows and shows the scrollbar.
const TOP_HEIGHT_ESTIMATE: f32 = tokens::css(230.0);

const PERIODS: [(&str, Period); 4] = [
  ("This month", Period::ThisMonth),
  ("Last month", Period::LastMonth),
  ("This year", Period::ThisYear),
  ("All time", Period::AllTime),
];

pub(crate) fn plays_label(app: &App, plays: u64) -> String {
  if plays == 1 {
    app.i18n.t("1 play")
  } else {
    app
      .i18n
      .t("{count} plays")
      .replace("{count}", &app.i18n.number(plays))
  }
}

pub(crate) const fn empty_key(period: Period) -> &'static str {
  match period {
    Period::ThisMonth => "Nothing yet this month. Play something and it shows up here.",
    Period::LastMonth => "Nothing was counted last month.",
    Period::ThisYear => "Nothing yet this year. Play something and it shows up here.",
    Period::AllTime => "Nothing yet. Play something and it shows up here.",
  }
}

/// Asks before erasing the figures: the history stays.
fn clear_message(app: &App) -> Message {
  Message::OpenDialog(
    Dialog {
      title: app.i18n.t("Clear your listening?"),
      body: app
        .i18n
        .t("Monthly and all-time listening figures are erased. Your history stays."),
      cancel: app.i18n.t("Cancel"),
      confirm: Some(app.i18n.t("Clear")),
    },
    Some(Box::new(Message::Ui(UiMessage::ClearListening))),
  )
}

fn header<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let back = tip(
    named(
      "listening-back",
      icon_pill(
        roles,
        icons::ALBUM_BACK,
        detail::BACK_ICON,
        detail::BACK_SIZE,
        Message::Back,
      ),
    ),
    app.i18n.t(tips::BACK),
  );
  let window_width = app.window.size.unwrap_or(crate::app::DEFAULT_WINDOW).width;
  let title = text(app.i18n.t("Your listening"))
    .size(detail::title_size(window_width))
    .font(fonts::BOLD)
    .color(roles.on_surface)
    .wrapping(Wrapping::None);
  row![
    back,
    title,
    space().width(Fill),
    outline_button(
      app,
      roles,
      "Create an image",
      Message::Share(ShareMessage::OpenRecap)
    ),
    outline_button(app, roles, "Clear", clear_message(app))
  ]
  .spacing(detail::BACK_MARGIN)
  .align_y(Vertical::Center)
  .into()
}

fn periods<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  Row::with_children(PERIODS.iter().map(|&(label, period)| {
    filter_chip(
      roles,
      app.i18n.t(label),
      app.ui.listening.period == period,
      Message::Ui(UiMessage::ListeningPeriod(period)),
    )
  }))
  .spacing(tokens::search_results::CHIPS_GAP)
  .into()
}

/// One large number and its label.
fn figure<'a>(roles: Roles, value: String, label: String, size: f32) -> Element<'a, Message> {
  let value = text(value)
    .size(size)
    .font(fonts::BOLD)
    .color(roles.primary)
    .wrapping(Wrapping::None);
  let label = text(label).size(detail::META_TEXT).color(roles.variant);
  container(
    row![value, label]
      .spacing(detail::SIDE_GAP)
      .align_y(Vertical::Center),
  )
  .padding([detail::MIX_PADDING_Y, detail::SIDE_PADDING])
  .width(Fill)
  .style(move |_| {
    container::Style::default()
      .background(roles.container)
      .border(border::rounded(detail::SIDE_RADIUS))
  })
  .into()
}

pub(crate) fn period_label(period: Period) -> &'static str {
  PERIODS
    .iter()
    .find(|(_, listed)| *listed == period)
    .map_or(PERIODS[0].0, |(label, _)| label)
}

/// Minutes of the shown period.
fn minutes_label(app: &App) -> String {
  let view = &app.ui.listening;
  let minutes = app.i18n.number(view.minutes);
  // All time: listens times duration, not measured time.
  if view.period == Period::AllTime && view.minutes > 0 {
    app.i18n.t("About {n}").replace("{n}", &minutes)
  } else {
    minutes
  }
}

fn figures<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let view = &app.ui.listening;
  let minutes = minutes_label(app);
  let window_width = app.window.size.unwrap_or(crate::app::DEFAULT_WINDOW).width;
  let size = detail::title_size(window_width);
  row![
    figure(roles, minutes, app.i18n.t("Minutes"), size),
    figure(
      roles,
      app.i18n.number(view.plays),
      app.i18n.t("Plays"),
      size
    ),
  ]
  .spacing(page::CARD_GAP)
  .into()
}

fn section<'a>(roles: Roles, title: String, rows: Column<'a, Message>) -> Column<'a, Message> {
  column![
    text(title)
      .size(tokens::text::SECTION_TITLE)
      .font(fonts::BOLD)
      .color(roles.on_surface)
      .line_height(LineHeight::Relative(page::H2_LINE)),
    space().height(page::H2_MARGIN),
    rows,
  ]
}

/// Rank, name and listens, as tall as a track row. Opens the artist page.
fn artist_row<'a>(
  app: &App,
  roles: Roles,
  rank: usize,
  name: &str,
  plays: u64,
) -> Element<'a, Message> {
  let message = Message::Ui(UiMessage::OpenArtist(name.to_string()));
  let line = |label: String, size: f32, color: Color| {
    text(label)
      .size(size)
      .color(color)
      .line_height(LineHeight::Relative(page::H2_LINE))
      .wrapping(Wrapping::None)
  };
  let title = app.i18n.name(name).to_string();
  let title = responsive(move |size| {
    line(
      ellipsize(&title, metrics::TITLE_TEXT, fonts::MEDIUM, size.width),
      metrics::TITLE_TEXT,
      roles.on_surface,
    )
    .font(fonts::MEDIUM)
    .into()
  })
  .width(Fill)
  .height(metrics::TITLE_TEXT * page::H2_LINE);
  let content = row![
    container(line(rank.to_string(), metrics::NUM_TEXT, roles.outline))
      .width(metrics::NUM_WIDTH)
      .align_x(Horizontal::Center),
    title,
    line(
      plays_label(app, plays),
      metrics::DURATION_TEXT,
      roles.outline
    ),
  ]
  .spacing(metrics::GAP)
  .height(Fill)
  .align_y(Vertical::Center);
  let entry = button(content)
    .padding([0.0, metrics::PADDING_X])
    .width(Fill)
    .height(metrics::HEIGHT)
    .style(move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: hovered.then_some(Background::Color(roles.container)),
        text_color: roles.on_surface,
        border: border::rounded(metrics::RADIUS),
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  focusable(entry)
    .on_activate(Some(message))
    .radius(metrics::RADIUS)
    .into()
}

fn lists<'a>(app: &'a App, roles: Roles, wide: bool) -> Element<'a, Message> {
  let view = &app.ui.listening;
  let top = (0..view.tracks.len()).map(|index| track_row(app, ListId::Listening, index));
  let top = crate::list_keys::keyed(app, ListId::Listening, Column::with_children(top));
  let tracks = section(roles, app.i18n.t("Top tracks"), column![top]);
  let artists = section(
    roles,
    app.i18n.t("Top artists"),
    Column::with_children(
      view
        .artists
        .iter()
        .enumerate()
        .map(|(index, (name, plays))| artist_row(app, roles, index + 1, name, *plays)),
    )
    .spacing(metrics::LIST_GAP),
  );
  if wide {
    row![tracks.width(FillPortion(3)), artists.width(FillPortion(2))]
      .spacing(page::SECTION_GAP)
      .into()
  } else {
    column![tracks, artists].spacing(page::SECTION_GAP).into()
  }
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  responsive(move |size| {
    let view = &app.ui.listening;
    let wide = size.width >= TWO_COLUMNS_MIN;
    let rows = if wide {
      view.tracks.len().max(view.artists.len())
    } else {
      view.tracks.len() + view.artists.len()
    };
    let mut body = column![header(app, roles), periods(app, roles), figures(app, roles),]
      .spacing(page::H2_MARGIN)
      .width(Fill);
    body = body.push(if view.tracks.is_empty() && view.artists.is_empty() {
      hint(app, roles, empty_key(view.period))
    } else {
      lists(app, roles, wide)
    });
    let height = TOP_HEIGHT_ESTIMATE + rows as f32 * metrics::PITCH + page::MAIN_BOTTOM;
    main_page(roles, body.into(), PAGE_ID, height > size.height).into()
  })
  .width(Fill)
  .height(Fill)
  .into()
}
