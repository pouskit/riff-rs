//! Panel under the search pill: the library, the search history and the ideas of YouTube. It started as Riff's
//! `#search-history-panel` (`initSearchHistory`, `app.js:10098-10246`, `styles.css:11003-11081`). The dimensions are
//! pixels CSS convertis par [`tokens::css`] ; voir [`tokens::search`].

use super::chrome::{PLAYER_HEIGHT, tip};
use super::home::{Roles, explicit_badge, page_scroll_style};
use super::window_frame::search_geometry;
use crate::app::{App, Message};
use crate::images::{ImageKey, SIZE_ROW};
use crate::search_bar::{Card, PanelRow};
use crate::theme::tokens::search as metrics;
use crate::theme::{fonts, icons, tokens};
use crate::ui::UiMessage;
use crate::ui_ids::{named, named_key};
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{
  Column, button, column, container, image, mouse_area, opaque, pin, row, scrollable, space, stack,
  text,
};
use iced::{Background, Color, ContentFit, Element, Fill, Padding, Point, border};

/// Identifier of the scrolling of the panel.
pub const SCROLL_ID: &str = "riff-search-panel";

/// Every line has the height of its picture.
const ROW_HEIGHT: f32 = metrics::THUMB + 2.0 * metrics::ROW_PADDING_Y;
const HEAD_HEIGHT: f32 =
  metrics::HEAD_TOP + metrics::HEAD_TEXT * metrics::TEXT_LINE + metrics::HEAD_BOTTOM;

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

fn line<'a>(label: String, size: f32, font: iced::Font, color: Color) -> Element<'a, Message> {
  text(label)
    .size(size)
    .font(font)
    .color(color)
    .line_height(LineHeight::Relative(metrics::TEXT_LINE))
    .wrapping(Wrapping::None)
    .into()
}

/// `.sh-thumb`: square or round thumbnail (artist), fallback icon while the image is missing.
fn thumb<'a>(app: &App, roles: Roles, card: &Card) -> Element<'a, Message> {
  let radius = if card.round {
    metrics::THUMB / 2.0
  } else {
    metrics::THUMB_RADIUS
  };
  let loaded = card
    .thumb
    .as_deref()
    .and_then(|url| app.images.get(&ImageKey::new(url, SIZE_ROW)).cloned());
  let content: Element<'a, Message> = match loaded {
    Some(handle) => image(handle)
      .width(metrics::THUMB)
      .height(metrics::THUMB)
      .content_fit(ContentFit::Cover)
      .border_radius(radius)
      .into(),
    None => icons::glyph_px(card.icon, metrics::THUMB_ICON),
  };
  container(content)
    .width(metrics::THUMB)
    .height(metrics::THUMB)
    .align_x(Horizontal::Center)
    .align_y(Vertical::Center)
    .clip(true)
    .style(move |_| {
      container::Style::default()
        .background(roles.highest)
        .color(roles.on_surface)
        .border(border::rounded(radius))
    })
    .into()
}

/// `.verified-check` : disque `primary`, coche `on-primary`.
pub(super) fn verified_check<'a>(roles: Roles) -> Element<'a, Message> {
  let layer = |glyph: &'static str, color: Color| {
    container(icons::glyph_px(glyph, metrics::VERIFIED))
      .style(move |_| container::Style::default().color(color))
  };
  stack![
    layer(icons::VERIFIED_DISC, roles.primary),
    layer(icons::VERIFIED_TICK, roles.on_primary),
  ]
  .into()
}

/// `.sh-info`: title (weight 600) and "Type • subtitle" line. A line without subtitle shows its title alone.
fn info<'a>(roles: Roles, card: &Card) -> Element<'a, Message> {
  let mut title = row![line(
    card.title.clone(),
    metrics::TITLE_TEXT,
    fonts::SEMIBOLD,
    roles.on_surface,
  )]
  .spacing(metrics::TITLE_GAP)
  .align_y(Vertical::Center);
  if card.verified {
    title = title.push(verified_check(roles));
  }
  let mut lines = column![title.clip(true)].width(Fill).clip(true);
  if !card.subtitle.is_empty() {
    let mut sub_line = row![].spacing(metrics::SUB_GAP).align_y(Vertical::Center);
    if card.explicit {
      sub_line = sub_line.push(explicit_badge(roles));
    }
    sub_line = sub_line.push(line(
      card.subtitle.clone(),
      metrics::SUB_TEXT,
      fonts::UI,
      roles.outline,
    ));
    lines = lines.push(sub_line.clip(true));
  }
  lines.into()
}

/// `.sh-remove`: round cross, invisible except on row hover (`opacity: 0`).
fn remove_button<'a>(
  app: &App,
  roles: Roles,
  row_hovered: bool,
  index: usize,
) -> Element<'a, Message> {
  let message = ui(UiMessage::HistoryRemove(index));
  let entry = focusable(
    button(icons::glyph_px(icons::SH_REMOVE, metrics::REMOVE_ICON))
      .padding(metrics::REMOVE_PADDING)
      .on_press(message.clone())
      .style(move |_, status| button::Style {
        text_color: if !row_hovered {
          Color::TRANSPARENT
        } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
          roles.on_surface
        } else {
          roles.outline
        },
        border: border::rounded(9999),
        ..button::Style::default()
      }),
  )
  .on_activate(Some(message))
  .radius(tokens::radius::FULL);
  tip(entry.into(), app.i18n.t("Remove"))
}

/// `.sh-row`: thumbnail, text and, for a history line, a cross. `surface-container-high` background on hover, the
/// line chosen with the arrows one step higher.
fn entry_row<'a>(
  app: &App,
  roles: Roles,
  at: usize,
  card: &Card,
  open: UiMessage,
  remove: Option<usize>,
) -> Element<'a, Message> {
  let hovered = app.ui.search.hover == Some(at);
  let chosen = app.ui.search.selected == Some(at);
  let open = ui(open);
  let body = focusable(
    button(
      row![thumb(app, roles, card), info(roles, card)]
        .spacing(metrics::ROW_GAP)
        .align_y(Vertical::Center),
    )
    .padding(0)
    .width(Fill)
    .style(|_, _| button::Style::default())
    .on_press(open.clone()),
  )
  .on_activate(Some(open))
  .radius(metrics::ROW_RADIUS);
  let line = row![body]
    .push(remove.map(|index| remove_button(app, roles, hovered, index)))
    .spacing(metrics::ROW_GAP)
    .align_y(Vertical::Center);
  let padded = container(line)
    .padding(Padding::from([
      metrics::ROW_PADDING_Y,
      metrics::ROW_PADDING_X,
    ]))
    .width(Fill)
    .height(ROW_HEIGHT)
    .style(move |_| {
      let style = container::Style::default().border(border::rounded(metrics::ROW_RADIUS));
      if chosen {
        style.background(Background::Color(roles.highest))
      } else if hovered {
        style.background(Background::Color(roles.high))
      } else {
        style
      }
    });
  let area = mouse_area(padded)
    .on_enter(ui(UiMessage::HistoryHover(Some(at))))
    .on_exit(ui(UiMessage::HistoryHover(None)));
  named_key("search-row", &at, area)
}

/// `.sh-head`: title of a part, with "Clear" for the history.
fn head<'a>(app: &App, roles: Roles, title: &str, clear: bool) -> Element<'a, Message> {
  let title = line(
    app.i18n.t(title),
    metrics::HEAD_TEXT,
    fonts::BOLD,
    roles.on_surface,
  );
  // The color comes from the button style: `.sh-clear` goes from `outline` to `on-surface` on hover.
  let clear = clear.then(|| {
    button(
      text(app.i18n.t("Clear"))
        .size(metrics::CLEAR_TEXT)
        .font(fonts::SEMIBOLD)
        .line_height(LineHeight::Relative(metrics::TEXT_LINE)),
    )
    .padding(0)
    .on_press(ui(UiMessage::HistoryClear))
    .style(move |_, status| button::Style {
      text_color: if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        roles.on_surface
      } else {
        roles.outline
      },
      ..button::Style::default()
    })
  });
  container(
    row![title, space().width(Fill)]
      .push(clear)
      .align_y(Vertical::Center),
  )
  .padding(Padding {
    top: metrics::HEAD_TOP,
    right: metrics::HEAD_SIDE,
    bottom: metrics::HEAD_BOTTOM,
    left: metrics::HEAD_SIDE,
  })
  .width(Fill)
  .height(HEAD_HEIGHT)
  .into()
}

/// "Also suggest from YouTube?", with its two answers.
fn question<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let answer = |label: &str, id: &'static str, allowed: bool, color: Color| {
    let message = ui(UiMessage::SuggestConsent(allowed));
    let entry = focusable(
      button(
        text(app.i18n.t(label))
          .size(metrics::CLEAR_TEXT)
          .font(fonts::SEMIBOLD),
      )
      .padding(Padding::from([
        metrics::ROW_PADDING_Y,
        metrics::ROW_PADDING_X,
      ]))
      .on_press(message.clone())
      .style(move |_, status| button::Style {
        text_color: color,
        background: matches!(status, button::Status::Hovered | button::Status::Pressed)
          .then_some(Background::Color(roles.highest)),
        border: border::rounded(9999),
        ..button::Style::default()
      }),
    )
    .on_activate(Some(message))
    .radius(tokens::radius::FULL);
    named(id, entry)
  };
  let label = text(app.i18n.t(
    "Also suggest from YouTube while typing? Your typing is sent to Google, without an account.",
  ))
  .size(metrics::SUB_TEXT)
  .color(roles.outline)
  .width(Fill);
  let buttons = row![
    answer("Allow", "search-allow", true, roles.primary),
    answer("No thanks", "search-deny", false, roles.on_surface),
  ]
  .spacing(metrics::ROW_GAP);
  container(column![label, buttons].spacing(metrics::ROW_PADDING_Y))
    .padding(Padding::from([metrics::HEAD_TOP, metrics::ROW_PADDING_X]))
    .width(Fill)
    .into()
}

/// Upper bound of the height of the question: its text on three lines, then the buttons.
const QUESTION_HEIGHT: f32 = 2.0 * metrics::HEAD_TOP
  + 3.0 * metrics::SUB_TEXT * metrics::TEXT_LINE
  + metrics::ROW_PADDING_Y
  + metrics::CLEAR_TEXT * metrics::TEXT_LINE
  + 2.0 * metrics::ROW_PADDING_Y;

/// Tallest the panel gets: down to the player bar in a low window.
fn max_height(app: &App) -> f32 {
  let (_, y, _) = search_geometry(app);
  let window = app.window.size.map_or(f32::INFINITY, |size| size.height);
  metrics::PANEL_MAX_HEIGHT.min(window - y - PLAYER_HEIGHT - metrics::PANEL_GAP)
}

/// Height left to the lines: the question stays at the bottom of the panel, whatever their number.
fn list_height(app: &App) -> f32 {
  let question = if app.ui.search.ask {
    QUESTION_HEIGHT
  } else {
    0.0
  };
  max_height(app) - question
}

/// The parts of the panel, from top to bottom: title, and number of lines.
fn parts(app: &App) -> [(&'static str, usize); 3] {
  let search = &app.ui.search;
  [
    ("Your library", search.library.len()),
    ("Search history", search.history.len()),
    ("YouTube suggestions", search.suggestions.len()),
  ]
}

/// Scrolling that shows the line `at`: none while it fits, otherwise it sits at the bottom of the panel.
#[must_use]
pub fn reveal_offset(app: &App, at: usize) -> f32 {
  if app.ui.search.open_list.is_some() {
    return 0.0;
  }
  let mut left = at;
  let mut bottom = metrics::PANEL_PADDING;
  for (_, count) in parts(app) {
    if count == 0 {
      continue;
    }
    bottom += HEAD_HEIGHT;
    if left < count {
      bottom += (left + 1) as f32 * ROW_HEIGHT;
      break;
    }
    bottom += count as f32 * ROW_HEIGHT;
    left -= count;
  }
  (bottom + metrics::PANEL_PADDING - list_height(app)).max(0.0)
}

/// The panel, absent while the field has no focus or there is nothing to show.
pub fn view(app: &App) -> Option<Element<'_, Message>> {
  let search = &app.ui.search;
  if !search.panel_shown() {
    return None;
  }
  let roles = Roles::of(app);
  let mut lines: Vec<Element<'_, Message>> = Vec::new();
  if search.open_list.is_some() {
    let card = Card {
      title: app.i18n.t("Open the whole playlist"),
      icon: icons::QUEUE_MUSIC,
      ..Card::default()
    };
    let line = entry_row(app, roles, 0, &card, UiMessage::LinkPlaylistOpen, None);
    lines.push(named("search-open-list", line));
  }
  let rows = search.panel_rows();
  let mut part = None;
  for (at, row) in rows.into_iter().enumerate() {
    let (title, card, open, remove) = match row {
      PanelRow::OpenList => continue,
      PanelRow::Library(index) => (
        "Your library",
        search.library[index].1.clone(),
        UiMessage::LibraryOpen(index),
        None,
      ),
      PanelRow::History(index) => (
        "Search history",
        search.history[index].clone(),
        UiMessage::HistoryOpen(index),
        Some(index),
      ),
      PanelRow::Suggestion(index) => (
        "YouTube suggestions",
        Card {
          title: search.suggestions[index].clone(),
          icon: icons::SEARCH,
          ..Card::default()
        },
        UiMessage::SuggestionOpen(index),
        None,
      ),
    };
    if part != Some(title) {
      part = Some(title);
      lines.push(head(app, roles, title, remove.is_some()));
    }
    lines.push(entry_row(app, roles, at, &card, open, remove));
  }
  // Without a line, the question is alone: no padding of an empty list above it.
  let padding = if lines.is_empty() {
    0.0
  } else {
    metrics::PANEL_PADDING
  };
  let content = container(Column::with_children(lines)).padding(padding);
  let list = scrollable(content)
    .id(SCROLL_ID)
    .direction(Direction::Vertical(
      Scrollbar::new()
        .width(tokens::home::SCROLLBAR)
        .scroller_width(tokens::home::SCROLLBAR)
        .margin(0),
    ))
    .style(move |_, status| page_scroll_style(roles, status));
  let (x, y, width) = search_geometry(app);
  let list = container(list).max_height(list_height(app));
  let panel = container(column![list].push(search.ask.then(|| question(app, roles))))
    .width(width)
    .max_height(max_height(app))
    .clip(true)
    .style(move |_| {
      container::Style::default()
        .background(roles.high)
        .color(roles.on_surface)
        .border(border::rounded(metrics::PANEL_RADIUS))
    });
  Some(pin(opaque(panel)).position(Point::new(x, y)).into())
}
