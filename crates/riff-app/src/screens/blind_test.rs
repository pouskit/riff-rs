//! Page of the blind test: the extract being played and its four answers, then the score.

use super::common::{action_pill, main_page};
use super::history::outline_button;
use super::home::Roles;
use super::right_panel::ellipsize;
use crate::app::{App, Message};
use crate::blind_test::{BlindMessage, BlindTest, Choice, EXTRACT, Phase};
use crate::images::{ImageKey, SIZE_CARD};
use crate::theme::tokens::{self, css};
use crate::theme::{fonts, icons};
use crate::ui_ids::named_key;
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::Wrapping;
use iced::widget::{Column, button, column, container, image, responsive, row, space, stack, text};
use iced::{Background, Color, Element, Fill, FillPortion, border};

const PAGE_ID: &str = "view-blind-test";
/// Wider, the four answers would be too far apart to compare.
const MAX_WIDTH: f32 = css(820.0);
const ANSWER_HEIGHT: f32 = css(76.0);
const GAP: f32 = css(12.0);
const RADIUS: f32 = css(16.0);
const TITLE_TEXT: f32 = css(16.0);
const ARTIST_TEXT: f32 = css(13.0);
const NOTE_TEXT: f32 = css(14.0);
const BADGE: f32 = css(28.0);
const MARK: f32 = css(20.0);
const BAR_HEIGHT: f32 = css(6.0);
/// Under the answers: the same height whatever it tells, so nothing moves at the reveal.
const FOOT_HEIGHT: f32 = css(96.0);
const COVER: f32 = css(96.0);
const RESULT_HEIGHT: f32 = css(46.0);
const RANK_HEIGHT: f32 = css(30.0);
const RANKING_WIDTH: f32 = css(340.0);
/// Height of the header, the bar and the grid: only used to know whether the page shows its scrollbar.
const PLAYING_HEIGHT: f32 = css(440.0);

fn blind(message: BlindMessage) -> Message {
  Message::BlindTest(message)
}

fn line<'a>(label: String, size: f32, color: Color) -> iced::widget::Text<'a> {
  text(label).size(size).color(color).wrapping(Wrapping::None)
}

/// One line, cut with "…" at the width it gets.
fn cut<'a>(label: String, size: f32, font: iced::Font, color: Color) -> Element<'a, Message> {
  responsive(move |room| {
    line(ellipsize(&label, size, font, room.width), size, color)
      .font(font)
      .into()
  })
  .width(Fill)
  .height(size * 1.35)
  .into()
}

fn panel<'a>(
  content: impl Into<Element<'a, Message>>,
  fill: Color,
) -> container::Container<'a, Message> {
  container(content).style(move |_| {
    container::Style::default()
      .background(fill)
      .border(border::rounded(RADIUS))
  })
}

/// The check mark of a right answer, on its disc.
fn tick<'a>(disc: Color, mark: Color) -> Element<'a, Message> {
  let layer = |glyph: &'static str, color: Color| {
    container(icons::glyph_px(glyph, MARK)).style(move |_| container::Style::default().color(color))
  };
  stack![
    layer(icons::VERIFIED_DISC, disc),
    layer(icons::VERIFIED_TICK, mark),
  ]
  .into()
}

fn header<'a>(app: &App, roles: Roles, game: &BlindTest) -> Element<'a, Message> {
  let window_width = app.window.size.unwrap_or(crate::app::DEFAULT_WINDOW).width;
  let size = tokens::album_detail::title_size(window_width);
  let subtitle = if game.phase == Phase::Finished {
    app.i18n.t("Blind test")
  } else {
    app
      .i18n
      .t("Extract {n} of {total}")
      .replace("{n}", &(game.round + 1).to_string())
      .replace("{total}", &game.total().to_string())
  };
  let names = column![
    cut(game.name.clone(), size, fonts::BOLD, roles.on_surface),
    line(subtitle, NOTE_TEXT, roles.variant),
  ]
  .spacing(css(2.0))
  .width(Fill);
  let score = app
    .i18n
    .t("Score: {n}")
    .replace("{n}", &app.i18n.number(u64::from(game.score)));
  let mut header = row![
    names,
    line(score, tokens::text::SECTION_TITLE, roles.primary).font(fonts::BOLD),
  ]
  .spacing(css(16.0))
  .align_y(Vertical::Center);
  // The host leads the game of a jam: a guest cannot stop it.
  if game.phase != Phase::Finished && !game.guest {
    header = header.push(outline_button(
      app,
      roles,
      "Stop",
      blind(BlindMessage::Stop),
    ));
  }
  header.into()
}

/// How much of the extract has been heard.
fn time_bar<'a>(roles: Roles, game: &BlindTest) -> Element<'a, Message> {
  const PARTS: u16 = 1000;
  let share = match game.phase {
    Phase::Preparing => 0.0,
    Phase::Playing => game.elapsed.as_secs_f32() / EXTRACT.as_secs_f32(),
    Phase::Reveal | Phase::Finished => 1.0,
  };
  let done = (share.clamp(0.0, 1.0) * f32::from(PARTS)) as u16;
  let mut bar = row![];
  if done > 0 {
    bar = bar.push(
      panel(space(), roles.primary)
        .width(FillPortion(done))
        .height(BAR_HEIGHT),
    );
  }
  if done < PARTS {
    bar = bar.push(space().width(FillPortion(PARTS - done)));
  }
  panel(bar, roles.highest)
    .width(Fill)
    .height(BAR_HEIGHT)
    .into()
}

fn answer<'a>(app: &App, roles: Roles, game: &BlindTest, place: usize) -> Element<'a, Message> {
  let Some(choice) = game.choices.get(place) else {
    return space().width(Fill).into();
  };
  let error = app.theme.scheme.error;
  let error = Color::from_rgb8(error.red, error.green, error.blue);
  let right = game.revealed() == Some(place);
  let picked = game.picked == Some(place);
  let revealed = game.phase == Phase::Reveal;
  let (fill, ink, soft, edge) = if right {
    (
      roles.primary,
      roles.on_primary,
      roles.on_primary,
      roles.primary,
    )
  } else if revealed && picked {
    (roles.container, roles.on_surface, roles.variant, error)
  } else if picked {
    (roles.high, roles.on_surface, roles.variant, roles.primary)
  } else if revealed {
    (
      roles.container,
      roles.variant,
      roles.outline,
      Color::TRANSPARENT,
    )
  } else {
    (
      roles.container,
      roles.on_surface,
      roles.variant,
      Color::TRANSPARENT,
    )
  };
  let badge: Element<'a, Message> = if right {
    tick(roles.on_primary, roles.primary)
  } else if revealed && picked {
    icons::glyph_px(icons::CLOSE, css(16.0))
  } else {
    line((place + 1).to_string(), NOTE_TEXT, ink)
      .font(fonts::BOLD)
      .into()
  };
  let badge = container(badge)
    .center_x(BADGE)
    .center_y(BADGE)
    .style(move |_| {
      let background = if right {
        Color::TRANSPARENT
      } else {
        roles.highest
      };
      container::Style::default()
        .background(background)
        .color(if revealed && picked && !right {
          error
        } else {
          ink
        })
        .border(border::rounded(BADGE / 2.0))
    });
  let names = column![
    cut(
      app.i18n.name(&choice.title).to_string(),
      TITLE_TEXT,
      fonts::MEDIUM,
      ink
    ),
    cut(
      app.i18n.name(&choice.artist).to_string(),
      ARTIST_TEXT,
      fonts::UI,
      soft
    ),
  ]
  .width(Fill);
  let content = row![badge, names]
    .spacing(GAP)
    .height(Fill)
    .align_y(Vertical::Center);
  let message = (game.phase == Phase::Playing && game.picked.is_none())
    .then(|| blind(BlindMessage::Answer(place)));
  let entry = button(content)
    .padding([0.0, css(16.0)])
    .width(Fill)
    .height(ANSWER_HEIGHT)
    .on_press_maybe(message.clone())
    .style(move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: Some(Background::Color(if hovered { roles.high } else { fill })),
        text_color: ink,
        border: border::rounded(RADIUS).color(edge).width(2.0),
        ..button::Style::default()
      }
    });
  let entry: Element<'a, Message> = match message {
    Some(message) => focusable(entry)
      .on_activate(Some(message))
      .radius(RADIUS)
      .into(),
    None => entry.into(),
  };
  named_key("blind-answer", &place, entry)
}

fn grid<'a>(app: &App, roles: Roles, game: &BlindTest) -> Element<'a, Message> {
  column![
    row![answer(app, roles, game, 0), answer(app, roles, game, 1)].spacing(GAP),
    row![answer(app, roles, game, 2), answer(app, roles, game, 3)].spacing(GAP),
  ]
  .spacing(GAP)
  .into()
}

fn note<'a>(app: &App, roles: Roles, key: &str) -> Element<'a, Message> {
  container(line(app.i18n.t(key), NOTE_TEXT, roles.variant))
    .center_x(Fill)
    .center_y(FOOT_HEIGHT)
    .into()
}

/// Cover of the right answer and what the answer is worth.
fn reveal<'a>(app: &App, roles: Roles, game: &BlindTest) -> Element<'a, Message> {
  let picture = game
    .cover
    .as_deref()
    .and_then(|url| app.images.get(&ImageKey::new(url, SIZE_CARD)).cloned());
  let cover: Element<'a, Message> = match picture {
    Some(handle) => image(handle)
      .width(COVER)
      .height(COVER)
      .content_fit(iced::ContentFit::Cover)
      .border_radius(css(8.0))
      .into(),
    None => container(icons::glyph_px(icons::MUSIC_NOTE, css(32.0)))
      .center_x(COVER)
      .center_y(COVER)
      .style(move |_| {
        container::Style::default()
          .background(roles.highest)
          .color(roles.variant)
          .border(border::rounded(css(8.0)))
      })
      .into(),
  };
  let right = game.picked.is_some() && game.picked == game.revealed();
  let verdict = if right {
    app.i18n.t("Right!")
  } else if game.picked.is_some() {
    app.i18n.t("Wrong answer")
  } else {
    app.i18n.t("Time's up")
  };
  let gained = app
    .i18n
    .t("+{n} points")
    .replace("{n}", &app.i18n.number(u64::from(game.gained)));
  let answer = game
    .revealed()
    .and_then(|place| game.choices.get(place))
    .map(|Choice { title, artist }| format!("{title} · {artist}"))
    .unwrap_or_default();
  let lines = column![
    line(verdict, tokens::text::SECTION_TITLE, roles.on_surface).font(fonts::BOLD),
    cut(answer, NOTE_TEXT, fonts::UI, roles.variant),
    line(gained, TITLE_TEXT, roles.primary).font(fonts::MEDIUM),
  ]
  .spacing(css(4.0))
  .width(Fill);
  row![cover, lines]
    .spacing(css(16.0))
    .height(FOOT_HEIGHT)
    .align_y(Vertical::Center)
    .into()
}

fn playing<'a>(app: &App, roles: Roles, game: &BlindTest) -> Column<'a, Message> {
  if game.phase == Phase::Preparing {
    let waiting = panel(
      line(
        app.i18n.t("Loading the next extract…"),
        TITLE_TEXT,
        roles.variant,
      ),
      roles.container,
    )
    .center_x(Fill)
    .center_y(2.0 * ANSWER_HEIGHT + GAP);
    return column![time_bar(roles, game), waiting, space().height(FOOT_HEIGHT)];
  }
  let foot = if game.phase == Phase::Reveal {
    reveal(app, roles, game)
  } else if game.picked.is_some() {
    waiting(app, roles, game)
  } else {
    note(app, roles, "Answer with a click or with keys 1 to 4")
  };
  // Beside the verdict, not under it: the ranking is read during the reveal, without scrolling.
  let foot = if game.phase == Phase::Reveal && !game.scores.is_empty() {
    row![
      container(foot).width(Fill),
      container(ranking(app, roles, game)).width(RANKING_WIDTH),
    ]
    .spacing(GAP)
    .into()
  } else {
    foot
  };
  column![time_bar(roles, game), grid(app, roles, game), foot]
}

/// Answer given, the other players of the jam still have theirs to give.
fn waiting<'a>(app: &App, roles: Roles, game: &BlindTest) -> Element<'a, Message> {
  let answered = app
    .i18n
    .t("{n} answered")
    .replace("{n}", &game.answered.len().to_string());
  let lines = column![
    line(
      app.i18n.t("Waiting for the others…"),
      NOTE_TEXT,
      roles.variant
    ),
    line(answered, ARTIST_TEXT, roles.outline),
  ]
  .spacing(css(4.0))
  .align_x(Horizontal::Center);
  container(lines).center_x(Fill).center_y(FOOT_HEIGHT).into()
}

/// The players of the jam, best first.
fn ranking<'a>(app: &App, roles: Roles, game: &BlindTest) -> Element<'a, Message> {
  let me = app.jam.as_ref().map(|jam| jam.me);
  let lines = game.scores.iter().enumerate().map(|(rank, one)| {
    let mine = Some(one.id) == me;
    let ink = if mine {
      roles.on_primary_container
    } else {
      roles.on_surface
    };
    let fill = if mine {
      roles.primary_container
    } else {
      roles.container
    };
    let gained = if one.gained > 0 {
      format!("+{}", app.i18n.number(u64::from(one.gained)))
    } else {
      String::new()
    };
    let content = row![
      container(line((rank + 1).to_string(), NOTE_TEXT, ink)).center_x(BADGE),
      cut(one.name.clone(), NOTE_TEXT, fonts::MEDIUM, ink),
      line(gained, ARTIST_TEXT, ink),
      line(app.i18n.number(u64::from(one.score)), TITLE_TEXT, ink).font(fonts::BOLD),
    ]
    .spacing(GAP)
    .height(Fill)
    .align_y(Vertical::Center);
    panel(content, fill)
      .padding([0.0, css(12.0)])
      .width(Fill)
      .height(RANK_HEIGHT)
      .into()
  });
  column![
    line(
      app.i18n.t("Ranking"),
      tokens::text::SECTION_TITLE,
      roles.on_surface
    )
    .font(fonts::BOLD),
    Column::with_children(lines).spacing(css(4.0)),
  ]
  .spacing(css(8.0))
  .into()
}

/// One revealed extract of the finished game.
fn result<'a>(
  app: &App,
  roles: Roles,
  place: usize,
  game: &BlindTest,
) -> Option<Element<'a, Message>> {
  let outcome = game.outcomes.get(place)?;
  let error = app.theme.scheme.error;
  let mark: Element<'a, Message> = if outcome.right {
    tick(roles.primary, roles.on_primary)
  } else {
    icons::glyph_px(icons::CLOSE, css(16.0))
  };
  let error = Color::from_rgb8(error.red, error.green, error.blue);
  let mark = container(mark)
    .center_x(BADGE)
    .style(move |_| container::Style::default().color(error));
  let names = column![
    cut(
      app.i18n.name(&outcome.answer.title).to_string(),
      NOTE_TEXT,
      fonts::MEDIUM,
      roles.on_surface
    ),
    cut(
      app.i18n.name(&outcome.answer.artist).to_string(),
      ARTIST_TEXT,
      fonts::UI,
      roles.variant
    ),
  ]
  .width(Fill);
  let gained = line(
    app.i18n.number(u64::from(outcome.gained)),
    NOTE_TEXT,
    roles.variant,
  );
  Some(
    row![mark, names, gained]
      .spacing(GAP)
      .height(RESULT_HEIGHT)
      .align_y(Vertical::Center)
      .into(),
  )
}

fn finished<'a>(app: &App, roles: Roles, game: &BlindTest) -> Column<'a, Message> {
  let right = game.outcomes.iter().filter(|outcome| outcome.right).count();
  let summary = app
    .i18n
    .t("{n} of {total} right")
    .replace("{n}", &right.to_string())
    .replace("{total}", &game.outcomes.len().to_string());
  let again = game.list.is_some().then(|| {
    action_pill(
      roles,
      app.i18n.t("Play again"),
      icons::PL_PLAY,
      true,
      Some(blind(BlindMessage::PlayAgain)),
    )
  });
  let actions = row![]
    .extend(again)
    .push(outline_button(
      app,
      roles,
      "Close",
      blind(BlindMessage::Close),
    ))
    .spacing(GAP)
    .align_y(Vertical::Center);
  let results = Column::with_children(
    (0..game.outcomes.len()).filter_map(|place| result(app, roles, place, game)),
  );
  let ranking = (!game.scores.is_empty()).then(|| ranking(app, roles, game));
  column![
    row![
      line(summary, tokens::text::SECTION_TITLE, roles.on_surface).font(fonts::BOLD),
      space().width(Fill),
      actions,
    ]
    .align_y(Vertical::Center),
  ]
  .extend(ranking)
  .push(results)
}

/// Only used to know whether the page shows its scrollbar.
fn ranking_height(game: &BlindTest) -> f32 {
  if game.scores.is_empty() {
    0.0
  } else {
    css(56.0) + game.scores.len() as f32 * (RANK_HEIGHT + css(4.0))
  }
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let Some(game) = app.blind.as_deref() else {
    return super::common::empty_hint(app, "Blind test");
  };
  responsive(move |size| {
    let (body, height) = if game.phase == Phase::Finished {
      (
        finished(app, roles, game),
        css(140.0) + game.outcomes.len() as f32 * RESULT_HEIGHT + ranking_height(game),
      )
    } else {
      (
        playing(app, roles, game),
        // Beside the verdict: it only adds what is taller than it.
        PLAYING_HEIGHT + (ranking_height(game) - FOOT_HEIGHT).max(0.0),
      )
    };
    let body = column![header(app, roles, game), body.spacing(css(16.0))]
      .spacing(css(20.0))
      .max_width(MAX_WIDTH);
    let body = container(body).width(Fill).align_x(Horizontal::Center);
    let overflow = height + tokens::home::MAIN_BOTTOM > size.height;
    main_page(roles, body.into(), PAGE_ID, overflow).into()
  })
  .width(Fill)
  .height(Fill)
  .into()
}
