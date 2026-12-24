//! The card to share: one view for the preview in the window and for the final image (`crate::share_card`).

use crate::share_card::{
  ARTISTS_WIDTH, COLUMN, COLUMNS_GAP, COVER, CardData, Colors, FIGURES_GAP, Fitted, GUTTER, HEIGHT,
  Kind, LEADING, LINE_GAP, Line, MARGIN, RANK_WIDTH, RECAP_COVER, RECAP_GAP, RECAP_MARGIN,
  TRACKS_WIDTH, WIDTH,
};
use crate::theme::{fonts, icons, tokens};
use iced::alignment::{Horizontal, Vertical};
use iced::widget::image::Handle;
use iced::widget::text::{LineHeight, Shaping, Wrapping};
use iced::widget::{Column, Text, column, container, image, row, space, stack, text};
use iced::{
  Background, Border, Color, ContentFit, Element, Fill, Font, Gradient, Padding, Radians, Shadow,
  Vector, border, gradient,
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
      label(format!("{RIGHT_TO_LEFT_MARK}{row}"), size, font, color)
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
    right: 28.0 * unit,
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
    label(
      labels.empty.clone(),
      17.0 * unit,
      fonts::MEDIUM,
      colors.soft,
    )
    .wrapping(Wrapping::Word)
    .width(Fill)
    .into()
  } else {
    let spacing = 5.0 * unit;
    let mut heard = column![title(&labels.tracks)].spacing(spacing);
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
    let mut names = column![title(&labels.artists)].spacing(spacing);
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
