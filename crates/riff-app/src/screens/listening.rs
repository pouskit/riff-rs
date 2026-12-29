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
use crate::refusals::{Refusal, Slot};
use crate::share_card::window::ShareMessage;
use crate::theme::tokens;
use crate::theme::tokens::album_detail as detail;
use crate::theme::tokens::home as page;
use crate::theme::tokens::track_row as metrics;
use crate::theme::{fonts, icons};
use crate::ui::{ListId, UiMessage};
use crate::ui_ids::named;
use crate::user_data::Track;
use crate::widgets::dialog::Dialog;
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Column, Row, button, column, container, responsive, row, space, text};
use iced::{Background, Color, Element, Fill, FillPortion, border};
use riff_taste::Routine;

pub(crate) const PAGE_ID: &str = "view-listening";
/// Narrower than this, the artists go under the tracks.
const TWO_COLUMNS_MIN: f32 = 760.0;
/// Back button, period chips and figures: only used to know whether the page overflows and shows the scrollbar.
const TOP_HEIGHT_ESTIMATE: f32 = tokens::css(230.0);
/// The bars of the hours, and the least one of them shows.
const CHART_HEIGHT: f32 = tokens::css(96.0);
const BAR_MIN: f32 = tokens::css(2.0);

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

/// Asks before erasing the figures and what Riff has learned: the history stays.
fn clear_message(app: &App) -> Message {
  Message::OpenDialog(
    Dialog {
      title: app.i18n.t("Clear your listening?"),
      body: app.i18n.t(
        "Your listening figures and journal, what Riff has learned and the songs you turned away are erased. Your history stays. Backups keep the old state for up to five weeks.",
      ),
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

const fn dominant_key(slot: Slot) -> &'static str {
  match slot {
    Slot::Morning => "You listen most in the morning.",
    Slot::Afternoon => "You listen most in the afternoon.",
    Slot::Evening => "You listen most in the evening.",
    Slot::Night => "You listen most at night.",
  }
}

fn routine_key(routine: Routine) -> &'static str {
  match routine {
    Routine::Hour(hour) => match Slot::of(hour) {
      Slot::Morning => "Often in the morning",
      Slot::Afternoon => "Often in the afternoon",
      Slot::Evening => "Often in the evening",
      Slot::Night => "Often at night",
    },
    Routine::Weekends => "At weekends",
    Routine::Weekdays => "On weekdays",
    Routine::Days => "Several days a week",
  }
}

const fn refusal_key(refusal: Refusal) -> &'static str {
  match refusal {
    Refusal::NotNow(Slot::Morning) => "Not in the morning",
    Refusal::NotNow(Slot::Afternoon) => "Not in the afternoon",
    Refusal::NotNow(Slot::Evening) => "Not in the evening",
    Refusal::NotNow(Slot::Night) => "Not at night",
    Refusal::Less => "Less like this",
  }
}

fn small<'a>(label: String, color: Color) -> text::Text<'a> {
  text(label).size(detail::META_TEXT).color(color)
}

/// One bar per hour of the day, and the part of the day that has the most.
fn clock<'a>(app: &App, roles: Roles, hours: &[u32; 24]) -> Column<'a, Message> {
  let most = hours.iter().copied().max().unwrap_or(0).max(1) as f32;
  let bars = Row::with_children(hours.iter().map(|&listens| {
    let height = (listens as f32 / most * CHART_HEIGHT).max(BAR_MIN);
    let bar = container(space())
      .width(Fill)
      .height(height)
      .style(move |_| container::Style::default().background(roles.primary));
    container(bar)
      .height(CHART_HEIGHT)
      .width(Fill)
      .align_y(Vertical::Bottom)
      .into()
  }))
  .spacing(metrics::LIST_GAP);
  let axis = Row::with_children(["00:00", "06:00", "12:00", "18:00"].map(|hour| {
    container(small(hour.to_string(), roles.outline))
      .width(Fill)
      .into()
  }));
  let sum = |slot| {
    let hours = (0..24_u8).zip(hours);
    let of = hours.filter(|(hour, _)| Slot::of(*hour) == slot);
    of.map(|(_, &listens)| u64::from(listens)).sum::<u64>()
  };
  let slots = [Slot::Night, Slot::Evening, Slot::Afternoon, Slot::Morning];
  let dominant = slots.into_iter().max_by_key(|&slot| sum(slot));
  let sentence = dominant.map(|slot| small(app.i18n.t(dominant_key(slot)), roles.variant));
  column![bars, axis].push(sentence).spacing(detail::SIDE_GAP)
}

/// Title and artist of a song, what Riff has kept of it, and what can be done about it.
fn learned_row<'a>(
  app: &App,
  roles: Roles,
  track: &Track,
  kept: String,
  action: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
  let artist = track.artist.as_deref().unwrap_or_default();
  let title = app.i18n.name(track.title_text());
  let label = if artist.is_empty() {
    title.to_string()
  } else {
    format!("{title} · {}", app.i18n.name(artist))
  };
  let label = responsive(move |size| {
    text(ellipsize(
      &label,
      metrics::TITLE_TEXT,
      fonts::MEDIUM,
      size.width,
    ))
    .size(metrics::TITLE_TEXT)
    .font(fonts::MEDIUM)
    .color(roles.on_surface)
    .line_height(LineHeight::Relative(page::H2_LINE))
    .wrapping(Wrapping::None)
    .into()
  })
  .width(Fill)
  .height(metrics::TITLE_TEXT * page::H2_LINE);
  row![label, small(kept, roles.outline)]
    .push(action)
    .spacing(metrics::GAP)
    .padding([0.0, metrics::PADDING_X])
    .height(metrics::HEIGHT)
    .align_y(Vertical::Center)
    .into()
}

/// "What Riff has learned", whatever the period.
fn learned<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  let learned = &app.ui.listening.learned;
  let part = |title: &str, content: Column<'a, Message>| {
    column![small(app.i18n.t(title), roles.variant), content].spacing(detail::SIDE_GAP)
  };
  let mut parts = Column::new().spacing(page::H2_MARGIN);
  if let Some(hours) = &learned.hours {
    parts = parts.push(part("Your hours", clock(app, roles, hours)));
  }
  if !learned.habits.is_empty() {
    let rows = learned.habits.iter().map(|(track, routine)| {
      let kept = app.i18n.t(routine_key(*routine));
      learned_row(app, roles, track, kept, None)
    });
    parts = parts.push(part("Your habits", Column::with_children(rows)));
  }
  if !learned.set_aside.is_empty() {
    let rows = learned.set_aside.iter().map(|aside| {
      let said = aside.said.iter().map(|&one| app.i18n.t(refusal_key(one)));
      let kept = said.collect::<Vec<_>>().join(", ");
      let again = Message::Ui(UiMessage::ProposeAgain(aside.id.clone()));
      let again = outline_button(app, roles, "Propose again", again);
      learned_row(app, roles, &aside.track, kept, Some(again))
    });
    parts = parts.push(part("Set aside", Column::with_children(rows)));
  }
  if learned.hours.is_none() && learned.habits.is_empty() && learned.set_aside.is_empty() {
    let nothing = app.i18n.t("Nothing yet: it takes a few days of listening.");
    parts = parts.push(small(nothing, roles.variant));
  }
  section(roles, app.i18n.t("What Riff has learned"), column![parts]).into()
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
    body = body.push(learned(app, roles));
    let kept = &view.learned;
    let rows = rows + kept.habits.len() + kept.set_aside.len();
    let chart = kept.hours.map_or(0.0, |_| CHART_HEIGHT);
    let height = TOP_HEIGHT_ESTIMATE + chart + rows as f32 * metrics::PITCH + page::MAIN_BOTTOM;
    main_page(roles, body.into(), PAGE_ID, height > size.height).into()
  })
  .width(Fill)
  .height(Fill)
  .into()
}
