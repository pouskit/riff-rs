//! The card to share: one view for the preview in the window and for the final image (`crate::share_card`), and the
//! "Create an image" window around the preview.

use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::screens::right_panel::ellipsize;
use crate::share_card::window::{ShareMessage, ShareWindow};
use crate::share_card::{
  ARTISTS_WIDTH, COLUMN, COLUMNS_GAP, COVER, CardData, Colors, FIGURES_GAP, Fitted, GUTTER, HEIGHT,
  Kind, LEADING, LINE_GAP, Line, MARGIN, RANK_WIDTH, RECAP_COVER, RECAP_GAP, RECAP_MARGIN,
  TRACKS_WIDTH, WIDTH,
};
use crate::theme::{fonts, icons, tokens};
use crate::ui::UiMessage;
use crate::ui_ids::{named, named_key};
use crate::widgets::button::{filled, text_button, text_style, tonal, tonal_style};
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::image::Handle;
use iced::widget::text::{LineHeight, Shaping, Wrapping};
use iced::widget::{
  Column, Text, button, checkbox, column, container, image, row, scrollable, space, stack, text,
};
use iced::{
  Background, Border, Color, ContentFit, Element, Fill, Font, Gradient, Padding, Radians, Shadow,
  Size, Vector, border, gradient,
};

/// Forces the base direction of a row that starts with a left-to-right word inside a right-to-left line.
const RIGHT_TO_LEFT_MARK: char = '\u{200f}';

/// One row of text, never wrapped: rows are broken beforehand.
fn label<'a>(content: String, size: f32, font: Font, color: Color) -> Text<'a> {
  text(content)
    .size(size)
    .font(font)
    .color(color)
    .line_height(LineHeight::Relative(LEADING))
    .shaping(Shaping::Advanced)
    .wrapping(Wrapping::None)
}

/// Rows of one paragraph, aligned on the side its script starts from.
fn rows<'a, M: 'a>(
  content: &[String],
  size: f32,
  font: Font,
  color: Color,
  rtl: bool,
) -> Element<'a, M> {
  Column::with_children(content.iter().map(|row| {
    if rtl {
      // Placed by a container: iced misplaces a single right-aligned row of a right-to-left script.
      let row = format!("{RIGHT_TO_LEFT_MARK}{row}");
      container(label(row, size, font, color))
        .width(Fill)
        .align_x(Horizontal::Right)
        .into()
    } else {
      label(row.clone(), size, font, color).into()
    }
  }))
  .width(Fill)
  .into()
}

/// The cover, or a flat panel with a note, above a soft shadow.
fn cover<'a, M: 'a>(
  handle: Option<&Handle>,
  colors: Colors,
  side: f32,
  radius: f32,
  unit: f32,
) -> Element<'a, M> {
  let shadow = Shadow {
    color: Color {
      a: 0.45,
      ..Color::BLACK
    },
    offset: Vector::new(0.0, side * 0.05 * unit),
    blur_radius: side * 0.14 * unit,
  };
  let (side, radius) = (side * unit, radius * unit);
  let picture: Element<'a, M> = match handle {
    Some(handle) => image(handle.clone())
      .width(side)
      .height(side)
      .content_fit(ContentFit::Cover)
      .border_radius(radius)
      .into(),
    None => container(icons::glyph_px(
      icons::MUSIC_NOTE,
      side * 0.34 / tokens::css(1.0),
    ))
    .center(side)
    .style(move |_| {
      container::Style::default()
        .background(colors.panel)
        .color(colors.accent)
        .border(border::rounded(radius))
    })
    .into(),
  };
  container(picture)
    .style(move |_| container::Style {
      border: border::rounded(radius),
      shadow,
      ..container::Style::default()
    })
    .into()
}

/// "Riff", bottom right, and what goes bottom left.
fn footer<'a, M: 'a>(left: Option<String>, colors: Colors, unit: f32) -> Element<'a, M> {
  let left: Element<'a, M> = left.map_or_else(
    || space().into(),
    |left| label(left, 12.0 * unit, fonts::MEDIUM, colors.soft).into(),
  );
  container(
    row![
      left,
      space().width(Fill),
      label("Riff".to_string(), 17.0 * unit, fonts::BOLD, colors.soft)
    ]
    .align_y(Vertical::Bottom),
  )
  .width(Fill)
  .height(Fill)
  .align_y(Vertical::Bottom)
  .padding(Padding {
    top: 0.0,
    right: MARGIN * unit,
    bottom: 18.0 * unit,
    left: MARGIN * unit,
  })
  .into()
}

fn track<'a, M: 'a>(data: &CardData, unit: f32) -> Element<'a, M> {
  let Fitted::Track {
    lines,
    size,
    title,
    title_size,
    artist,
    artist_size,
    source,
  } = &data.fitted
  else {
    return space().into();
  };
  let colors = data.colors;
  let rtl = |text: &str| crate::lyrics::rtl::is_rtl_text(text);
  let (title_rtl, artist_rtl) = match &data.kind {
    Kind::Track { title, artist, .. } => (rtl(title), rtl(artist)),
    Kind::Recap { .. } => (false, false),
  };
  let mut words = Column::new().width(COLUMN * unit);
  if !lines.is_empty() {
    let lyrics = Column::with_children(lines.iter().map(|Line { rows: content, rtl }| {
      rows(content, size * unit, fonts::BOLD, colors.text, *rtl)
    }))
    .spacing(size * LINE_GAP * unit);
    let accent = container(space())
      .width(36.0 * unit)
      .height(4.0 * unit)
      .style(move |_| {
        container::Style::default()
          .background(colors.accent)
          .border(border::rounded(2.0 * unit))
      });
    words = words
      .push(lyrics)
      .push(space().height(22.0 * unit))
      .push(accent)
      .push(space().height(14.0 * unit));
  }
  let gap = if lines.is_empty() { 12.0 } else { 2.0 };
  words = words
    .push(rows(
      title,
      title_size * unit,
      fonts::BOLD,
      colors.text,
      title_rtl,
    ))
    .push(space().height(gap * unit))
    .push(rows(
      artist,
      artist_size * unit,
      fonts::MEDIUM,
      colors.soft,
      artist_rtl,
    ));
  let body = container(
    row![cover(data.cover.as_ref(), colors, COVER, 20.0, unit), words]
      .spacing(GUTTER * unit)
      .align_y(Vertical::Center),
  )
  .height(Fill)
  .align_y(Vertical::Center)
  .padding(Padding::ZERO.left(MARGIN * unit));
  stack![body, footer(source.clone(), colors, unit)]
    .width(Fill)
    .height(Fill)
    .into()
}

/// One large number above its label.
fn figure<'a, M: 'a>(
  value: &str,
  name: &str,
  size: f32,
  colors: Colors,
  unit: f32,
) -> Element<'a, M> {
  column![
    label(value.to_string(), size * unit, fonts::BOLD, colors.text).line_height(1.1),
    label(name.to_string(), 14.0 * unit, fonts::MEDIUM, colors.soft),
  ]
  .into()
}

/// Two rows of a list: a name and its detail.
fn entry<'a, M: 'a>(first: &str, second: &str, colors: Colors, unit: f32) -> Column<'a, M> {
  column![
    label(first.to_string(), 15.0 * unit, fonts::SEMIBOLD, colors.text),
    label(second.to_string(), 12.0 * unit, fonts::UI, colors.soft),
  ]
}

fn recap<'a, M: 'a>(data: &CardData, unit: f32) -> Element<'a, M> {
  let (
    Kind::Recap {
      labels,
      minutes,
      plays,
      ..
    },
    Fitted::Recap {
      heading,
      figure_size,
      tracks,
      artists,
    },
  ) = (&data.kind, &data.fitted)
  else {
    return space().into();
  };
  let colors = data.colors;
  let head = row![
    cover(data.cover.as_ref(), colors, RECAP_COVER, 14.0, unit),
    column![
      label(heading.clone(), 14.0 * unit, fonts::BOLD, colors.accent),
      row![
        figure(minutes, &labels.minutes, *figure_size, colors, unit),
        figure(plays, &labels.plays, *figure_size, colors, unit),
      ]
      .spacing(FIGURES_GAP * unit),
    ]
    .spacing(8.0 * unit),
  ]
  .spacing(RECAP_GAP * unit)
  .height(RECAP_COVER * unit)
  .align_y(Vertical::Center);
  let rule = container(space())
    .width(Fill)
    .height(unit.max(1.0))
    .style(move |_| {
      container::Style::default().background(Color {
        a: 0.18,
        ..colors.text
      })
    });
  let title = |name: &str| label(name.to_string(), 14.0 * unit, fonts::BOLD, colors.accent);
  let lists: Element<'a, M> = if tracks.is_empty() && artists.is_empty() {
    let message = label(
      labels.empty.clone(),
      18.0 * unit,
      fonts::MEDIUM,
      colors.soft,
    )
    .wrapping(Wrapping::Word)
    .align_x(Horizontal::Center);
    container(message)
      .center(Fill)
      .padding(Padding::ZERO.bottom(48.0 * unit))
      .into()
  } else {
    let spacing = 7.0 * unit;
    let header = |name: &str| column![title(name), space().height(2.0 * unit)];
    let mut heard = column![header(&labels.tracks)].spacing(spacing);
    for (rank, (name, artist)) in tracks.iter().enumerate() {
      let number = label(
        (rank + 1).to_string(),
        15.0 * unit,
        fonts::BOLD,
        colors.accent,
      )
      .width(RANK_WIDTH * unit);
      heard = heard.push(row![number, entry(name, artist, colors, unit)]);
    }
    let mut names = column![header(&labels.artists)].spacing(spacing);
    for (name, plays) in artists {
      names = names.push(entry(name, plays, colors, unit));
    }
    row![
      heard.width(TRACKS_WIDTH * unit),
      names.width(ARTISTS_WIDTH * unit)
    ]
    .spacing(COLUMNS_GAP * unit)
    .into()
  };
  let body = column![
    head,
    space().height(18.0 * unit),
    rule,
    space().height(14.0 * unit),
    lists
  ]
  .padding(Padding {
    top: 32.0 * unit,
    right: RECAP_MARGIN * unit,
    bottom: 0.0,
    left: RECAP_MARGIN * unit,
  });
  stack![body, footer(None, colors, unit)]
    .width(Fill)
    .height(Fill)
    .into()
}

/// The card, 800 x 450 points multiplied by `unit`.
#[must_use]
pub fn card<'a, M: 'a>(data: &CardData, unit: f32) -> Element<'a, M> {
  let content = match data.kind {
    Kind::Track { .. } => track(data, unit),
    Kind::Recap { .. } => recap(data, unit),
  };
  let content: Element<'a, M> = match &data.backdrop {
    Some(backdrop) => stack![
      image(backdrop.clone())
        .width(WIDTH * unit)
        .height(HEIGHT * unit)
        .content_fit(ContentFit::Cover),
      content
    ]
    .into(),
    None => content,
  };
  let [top, middle, bottom] = data.colors.stops;
  let background = gradient::Linear::new(Radians(std::f32::consts::PI * 0.75))
    .add_stop(0.0, top)
    .add_stop(0.55, middle)
    .add_stop(1.0, bottom);
  container(content)
    .width(WIDTH * unit)
    .height(HEIGHT * unit)
    .clip(true)
    .style(move |_| container::Style {
      background: Some(Background::Gradient(Gradient::Linear(background))),
      border: Border::default(),
      ..container::Style::default()
    })
    .into()
}

/// Scrollable of the offered lines.
pub const LINES_ID: &str = "share-lines";
const LINE_ROW: f32 = 34.0;
const LINE_SPACING: f32 = 4.0;
const LINE_TEXT: f32 = 13.0;
const LINE_PADDING: f32 = 10.0;
/// Room of the scrollbar.
const SCROLLBAR: f32 = 12.0;
const LINES_WIDTH: f32 = 264.0;
const LINES_GAP: f32 = 16.0;
/// Padding of a modal, and what stays around it.
const MODAL_PADDING: f32 = 20.0;
const AROUND: f32 = 16.0;
/// Height of the title and of the buttons, with their spacing.
const HEADING_AND_BUTTONS: f32 = 96.0;
/// Narrowest window that holds its three buttons in French.
const NARROWEST: f32 = 480.0;

/// Scroll that shows the line `first` with two lines above it.
#[must_use]
pub fn lines_offset(first: usize) -> f32 {
  first.saturating_sub(2) as f32 * (LINE_ROW + LINE_SPACING)
}

/// Scale of the preview and width of the modal: the buttons stay in sight whatever the window.
#[must_use]
pub fn frame(window: Size, lines: bool) -> (f32, f32) {
  let side = if lines { LINES_WIDTH + LINES_GAP } else { 0.0 };
  let around = 2.0 * (AROUND + MODAL_PADDING);
  let unit = ((window.width - around - side) / WIDTH)
    .min((window.height - around - HEADING_AND_BUTTONS) / HEIGHT)
    .clamp(0.2, 1.0);
  let width = (WIDTH * unit + side + 2.0 * MODAL_PADDING).max(NARROWEST);
  (unit, width)
}

/// Size of the window the modal is laid out in.
#[must_use]
pub fn window_size(app: &App) -> Size {
  app.window.size.unwrap_or(DEFAULT_WINDOW)
}

fn send(message: ShareMessage) -> Message {
  Message::Share(message)
}

/// The lines to pick from, and the box that leaves them out.
fn picker<'a>(app: &'a App, state: &'a ShareWindow, height: f32) -> Element<'a, Message> {
  let hidden = state.no_lyrics;
  let toggle = focusable(
    checkbox(hidden)
      .label(app.i18n.t("Without lyrics"))
      .text_size(LINE_TEXT)
      .on_toggle(|value| send(ShareMessage::NoLyrics(value))),
  )
  .on_activate(Some(send(ShareMessage::NoLyrics(!hidden))));
  let room = LINES_WIDTH - SCROLLBAR - 2.0 * LINE_PADDING;
  let lines = Column::with_children(state.offered.iter().enumerate().map(|(index, line)| {
    let chosen = !hidden && state.chosen.contains(&index);
    let font = if chosen { fonts::SEMIBOLD } else { fonts::UI };
    let content = container(
      text(ellipsize(line, LINE_TEXT, font, room))
        .size(LINE_TEXT)
        .font(font)
        .shaping(Shaping::Advanced)
        .wrapping(Wrapping::None),
    )
    .height(Fill)
    .align_y(Vertical::Center);
    let message = send(ShareMessage::Pick(index));
    let entry = button(content)
      .width(Fill)
      .height(LINE_ROW)
      .padding([0.0, LINE_PADDING])
      .style(if chosen { tonal_style } else { text_style })
      .on_press(message.clone());
    named_key(
      "share-line",
      &index,
      focusable(entry).on_activate(Some(message)),
    )
  }))
  .spacing(LINE_SPACING)
  .padding(Padding::ZERO.right(SCROLLBAR));
  column![
    named("share-no-lyrics", toggle),
    scrollable(lines).id(LINES_ID).height(Fill)
  ]
  .spacing(10)
  .width(LINES_WIDTH)
  .height(height)
  .into()
}

/// Body of the "Create an image" window, the preview drawn at `unit`.
#[must_use]
pub fn window<'a>(app: &'a App, state: &'a ShareWindow, unit: f32) -> Element<'a, Message> {
  let mut body = row![named("share-preview", card(&state.card, unit))].spacing(LINES_GAP);
  if !state.offered.is_empty() {
    body = body.push(picker(app, state, HEIGHT * unit));
  }
  let ready = !app.ui.share_busy && !state.cover_pending;
  let status = if ready {
    String::new()
  } else {
    app.i18n.t("Loading...")
  };
  let buttons = row![
    text(status).size(LINE_TEXT),
    space().width(Fill),
    text_button(
      app.i18n.t("Close"),
      Some(Message::Ui(UiMessage::ModalClose))
    ),
    tonal(
      app.i18n.t("Save image"),
      ready.then(|| send(ShareMessage::Save))
    ),
    filled(
      app.i18n.t("Copy image"),
      ready.then(|| send(ShareMessage::Copy))
    ),
  ]
  .spacing(8)
  .align_y(Vertical::Center);
  column![body, buttons].spacing(12).into()
}
