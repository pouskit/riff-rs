//! "Next up": the queue, in the right column ([`super::right_panel`]) and in the expanded player: what was heard, dimmed,
//! the song that plays, lit, then what follows. It opens on the song that plays. Compact rows, virtualized: a click
//! plays, a drag reorders, the cross of the hovered row removes. The rows are those of [`ListId::Queue`]: they send the
//! messages of the track lists, with the index in the queue. See [`crate::theme::tokens::queue`].

use super::chrome::{tip, tips};
use super::home::{Roles, page_scroll_style, row_icon_pill};
use super::right_panel::ellipsize;
use super::sidebar::faded;
use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::images::{ImageKey, SIZE_ROW};
use crate::theme::fonts;
use crate::theme::icons;
use crate::theme::tokens::queue as metrics;
use crate::theme::tokens::sidebar as tabs;
use crate::ui::{ListId, SidePanel, TrackCommand, UiMessage};
use crate::ui_ids::{named, named_key};
use crate::widgets::button::text_button;
use crate::widgets::focus::focusable;
use crate::widgets::list::VirtualList;
use crate::widgets::list_focus::RowMark;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{
  Row, button, column, container, image, mouse_area, responsive, row, scrollable, space, stack,
  text,
};
use iced::{Background, Border, ContentFit, Element, Fill, Padding, border, mouse};

const LIST: ListId = ListId::Queue;

/// Share of the ink and of the cover of a song already heard.
const HEARD_INK: f32 = 0.6;
const HEARD_COVER: f32 = 0.5;

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

/// Rows marked "Added by you", from the top of "Next up". In a jam the second line says who added each track.
fn marked_by_hand(app: &App) -> usize {
  if app.jam.is_some() {
    0
  } else {
    app.player.pending_manual()
  }
}

/// The virtual window of "Next up" for a list `height` tall. The offset is kept inside the content: the queue may
/// have shrunk under a list that no longer scrolls, and so reports nothing.
fn next_up_window(app: &App, height: f32) -> VirtualList {
  let mut list = app.ui.list(LIST);
  list.viewport_height = height;
  let content = app.player.queue.len() as f32 * list.row_height;
  list.offset = list.offset.clamp(0.0, (content - height).max(0.0));
  list
}

/// Nothing to list beside the song that plays.
fn nothing_queued(app: &App) -> bool {
  app.player.up_next().is_empty() && app.player.queue.len() <= 1
}

/// Covers of the rows on screen, only while "Next up" is shown.
pub fn next_up_cover_urls(app: &App, out: &mut Vec<String>) {
  if app.seen_view() != SidePanel::Next || nothing_queued(app) {
    return;
  }
  // The list is never taller than the window.
  let height = app.window.layout_size().unwrap_or(DEFAULT_WINDOW).height;
  let visible = next_up_window(app, height).visible(app.player.queue.len());
  let songs = app.player.queue.get(visible).unwrap_or_default();
  out.extend(songs.iter().filter_map(|track| app.cover_of(track)));
}

/// `.np-queue-art`: 34 px cover, `surface-container-highest` background while the image is missing.
fn art<'a>(app: &App, c: Roles, index: usize, opacity: f32) -> Element<'a, Message> {
  let song = app.player.queue.get(index);
  let handle = song
    .and_then(|track| app.cover_of(track))
    .and_then(|url| app.images.get(&ImageKey::new(&url, SIZE_ROW)).cloned());
  match handle {
    Some(handle) => image(handle)
      .width(metrics::ART)
      .height(metrics::ART)
      .content_fit(ContentFit::Cover)
      .border_radius(metrics::ART_RADIUS)
      .opacity(opacity)
      .into(),
    None => container(space())
      .width(metrics::ART)
      .height(metrics::ART)
      .style(move |_| {
        container::Style::default()
          .background(c.highest)
          .border(border::rounded(metrics::ART_RADIUS))
      })
      .into(),
  }
}

/// "Added by {name}" of entry `index` during a jam.
fn added_by(app: &App, index: Option<usize>) -> Option<String> {
  let entry = app.jam.as_ref()?.entries.get(index?)?;
  Some(
    app
      .i18n
      .t("Added by {name}")
      .replace("{name}", &entry.by_name),
  )
}

/// `.np-queue-tab`: text width plus 10 px on each side, `on-surface` background at 10 % and 32 x 3 px bar if active.
pub(super) fn tab<'a>(
  c: Roles,
  label: String,
  active: bool,
  message: Message,
) -> Element<'a, Message> {
  let label = text(label)
    .size(tabs::TAB_TEXT)
    .font(if active {
      fonts::SEMIBOLD
    } else {
      fonts::MEDIUM
    })
    .wrapping(Wrapping::None);
  let underline: Element<'_, Message> = if active {
    container(space())
      .width(tabs::TAB_UNDERLINE_WIDTH)
      .height(tabs::TAB_UNDERLINE_HEIGHT)
      .style(move |_| {
        container::Style::default()
          .background(c.on_surface)
          .border(border::Border::default().rounded(border::top(tabs::TAB_UNDERLINE_HEIGHT)))
      })
      .into()
  } else {
    space().into()
  };
  // The stack takes the width of its first layer (the label, `Shrink`): the tab follows its text.
  let body = stack![
    container(label).center_y(Fill),
    container(underline)
      .width(Fill)
      .height(Fill)
      .align_x(Horizontal::Center)
      .align_y(Vertical::Bottom)
  ]
  .height(Fill);
  let entry = button(body)
    .padding([0.0, tabs::TAB_PADDING_X])
    .height(tabs::TAB_HEIGHT)
    .style(move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      button::Style {
        background: if active {
          Some(Background::Color(faded(
            c.on_surface,
            tabs::TAB_ACTIVE_SHARE,
          )))
        } else if hovered {
          Some(Background::Color(faded(
            c.on_surface,
            tabs::TAB_HOVER_SHARE,
          )))
        } else {
          None
        },
        text_color: if active || hovered {
          c.on_surface
        } else {
          c.variant
        },
        border: border::Border::default().rounded(border::top(tabs::TAB_RADIUS)),
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  focusable(entry)
    .on_activate(Some(message))
    .radius(tabs::TAB_RADIUS)
    .into()
}

/// Row of queue index `index`: cover, title and artist, then the mark of an addition by hand and, under the
/// pointer, the removal, which the song that plays does not have. `width`: that of the list.
fn entry_row<'a>(
  app: &'a App,
  c: Roles,
  index: usize,
  marked: bool,
  width: f32,
) -> Element<'a, Message> {
  let pitch = metrics::ROW_HEIGHT + metrics::BODY_GAP;
  let Some(track) = app.player.queue.get(index) else {
    return space().height(pitch).into();
  };
  let hovered = app.ui.row_hover == Some((LIST, index));
  let playing = app.player.index == Some(index);
  let heard = app.player.index.is_some_and(|current| index < current);
  // Dimmed, not hidden: a click plays it again.
  let ink = |color: iced::Color| {
    if heard {
      faded(color, HEARD_INK)
    } else {
      color
    }
  };
  let drop_target = app
    .ui
    .press
    .is_some_and(|press| press.list == LIST && press.over == index && press.from != index);
  let hover_mix = app
    .ui
    .row_fade
    .value((LIST, index), app.now, if hovered { 1.0 } else { 0.0 });
  let mut room = width
    - 2.0 * (metrics::BODY_PADDING_X + metrics::ROW_PADDING_X)
    - metrics::ART
    - 2.0 * metrics::ROW_GAP
    - metrics::ACTION;
  if marked {
    room -= metrics::MARK_ICON + metrics::ROW_GAP;
  }
  let artist = app.i18n.name(track.artist.as_deref().unwrap_or_default());
  let second = match added_by(app, Some(index)) {
    Some(by) => format!("{artist} · {by}"),
    None => artist.to_string(),
  };
  let line = |content: &str, size: f32, font, color| {
    text(ellipsize(content, size, font, room))
      .size(size)
      .font(font)
      .line_height(LineHeight::Relative(metrics::TEXT_LINE))
      .wrapping(Wrapping::None)
      .color(color)
  };
  let info = column![
    line(
      app.i18n.name(track.title_text()),
      metrics::TITLE_TEXT,
      fonts::MEDIUM,
      if playing {
        c.primary
      } else {
        ink(c.on_surface)
      }
    ),
    line(&second, metrics::ARTIST_TEXT, fonts::UI, ink(c.variant)),
  ]
  .spacing(metrics::INFO_GAP)
  .width(Fill)
  .clip(true);
  let mut content = Row::new()
    .push(art(app, c, index, if heard { HEARD_COVER } else { 1.0 }))
    .push(info)
    .spacing(metrics::ROW_GAP)
    .align_y(Vertical::Center);
  if marked {
    let mark = container(icons::glyph_px(icons::QUEUE_LIST, metrics::MARK_ICON))
      .style(move |_| container::Style::default().color(c.primary));
    content = content.push(named_key(
      "next-manual",
      &index,
      tip(mark.into(), app.i18n.t("Added by you")),
    ));
  }
  content = content.push(if hovered && !playing {
    let remove = ui(UiMessage::RowCommand(
      LIST,
      index,
      TrackCommand::RemoveFromQueue(index),
    ));
    named_key(
      "next-remove",
      &index,
      tip(
        row_icon_pill(
          c,
          icons::REMOVE,
          metrics::ACTION_ICON,
          metrics::ACTION,
          remove,
        ),
        app.i18n.t(tips::REMOVE_FROM_QUEUE),
      ),
    )
  } else {
    space()
      .width(metrics::ACTION)
      .height(metrics::ACTION)
      .into()
  });
  let lit = if playing {
    metrics::ROW_PLAYING_SHARE
  } else {
    metrics::ROW_HOVER_SHARE * hover_mix
  };
  let body = container(content)
    .padding([0.0, metrics::ROW_PADDING_X])
    .width(Fill)
    .height(metrics::ROW_HEIGHT)
    .align_y(Vertical::Center)
    .style(move |_| container::Style {
      background: Some(Background::Color(faded(c.on_surface, lit))),
      border: if drop_target {
        Border {
          color: c.primary,
          width: 2.0,
          radius: metrics::ROW_RADIUS.into(),
        }
      } else {
        border::rounded(metrics::ROW_RADIUS)
      },
      ..container::Style::default()
    });
  let area = mouse_area(body)
    .interaction(mouse::Interaction::Pointer)
    .on_press(ui(UiMessage::RowPressed(LIST, index)))
    .on_enter(ui(UiMessage::RowEntered(LIST, index)))
    .on_exit(ui(UiMessage::RowLeft(LIST, index)))
    .on_release(ui(UiMessage::RowReleased));
  let entry = focusable(area)
    .on_activate(Some(ui(UiMessage::RowActivated(LIST, index))))
    .on_context(move |position| ui(UiMessage::RowMenu(LIST, index, position)))
    .radius(metrics::ROW_RADIUS)
    .list_row(
      RowMark { list: LIST, index },
      crate::list_keys::cursor(app, LIST, index),
    );
  column![entry, space().height(metrics::BODY_GAP)]
    .height(pitch)
    .into()
}

/// The number of tracks to come and "Refresh" when it can change them, then the queue. Its name is on its tab.
pub(super) fn list<'a>(app: &'a App, c: Roles) -> Element<'a, Message> {
  let upcoming = app.player.up_next().len();
  let title = if upcoming > 0 {
    app.i18n.count(upcoming, "1 track", "{count} tracks")
  } else {
    String::new()
  };
  let title = text(title)
    .size(metrics::HEADING_TEXT)
    .font(fonts::BOLD)
    .color(c.variant)
    .width(Fill);
  let mut head = row![title].align_y(Vertical::Center);
  if app.renewal().is_some() {
    // Greyed while the other songs are on their way.
    let message = (!app.renewing()).then(|| ui(UiMessage::RenewQueue));
    head = head.push(named(
      "next-refresh",
      text_button(app.i18n.t("Refresh"), message),
    ));
  }
  let head = container(head)
    .height(metrics::LIST_HEAD_HEIGHT)
    .align_y(Vertical::Center)
    .padding(Padding {
      left: metrics::BODY_PADDING_X + metrics::ROW_PADDING_X,
      right: metrics::BODY_PADDING_X,
      ..Padding::ZERO
    });
  let body: Element<'a, Message> = if nothing_queued(app) {
    container(
      text(app.i18n.t("Nothing queued next"))
        .size(metrics::EMPTY_TEXT)
        .color(c.outline),
    )
    .padding([metrics::EMPTY_PADDING_Y, metrics::EMPTY_PADDING_X])
    .center_x(Fill)
    .into()
  } else {
    responsive(move |size| {
      let len = app.player.queue.len();
      let start = len - upcoming;
      let marked = start..start + marked_by_hand(app);
      let rows = next_up_window(app, size.height).window(len, |index| {
        entry_row(app, c, index, marked.contains(&index), size.width)
      });
      let rows = crate::list_keys::keyed(app, LIST, rows);
      scrollable(container(rows).padding([0.0, metrics::BODY_PADDING_X]))
        .id(LIST.scroll_id())
        .on_scroll(|viewport| {
          ui(UiMessage::ListScrolled(
            LIST,
            viewport.absolute_offset().y,
            viewport.bounds().height,
          ))
        })
        .direction(Direction::Vertical(
          Scrollbar::new().width(5).scroller_width(5).margin(0),
        ))
        .style(move |_, status| page_scroll_style(c, status))
        .width(Fill)
        .height(Fill)
        .into()
    })
    .into()
  };
  column![head, body].height(Fill).into()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::jam::state::{EntryMeta, JamState};
  use crate::user_data::Track;
  use riff_taste::Origin;

  fn track(index: usize) -> Track {
    Track {
      id: Some(format!("t{index}")),
      title: Some(format!("Song {index}")),
      ..Track::default()
    }
  }

  /// `count` tracks queued, the first one playing.
  fn playing(count: usize) -> App {
    let mut app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    app.player.queue = (0..count).map(track).collect();
    app.player.index = Some(0);
    app.player.current = Some(track(0));
    app
  }

  #[test]
  fn added_by_names_the_participant_only_during_a_jam() {
    let mut app = playing(0);
    assert_eq!(added_by(&app, Some(0)), None);
    let mut state = JamState::new(crate::jam::Role::Host, "Ana");
    state.entries.push(EntryMeta {
      uid: 1,
      by: 0,
      by_name: "Ana".to_string(),
    });
    app.jam = Some(Box::new(state));
    assert_eq!(added_by(&app, Some(0)).as_deref(), Some("Added by Ana"));
    assert_eq!(added_by(&app, Some(1)), None);
    assert_eq!(added_by(&app, None), None);
  }

  #[test]
  fn an_addition_by_hand_is_marked_until_it_is_played() {
    let mut app = playing(3);
    assert_eq!(marked_by_hand(&app), 0);
    app.player.enqueue(vec![track(7)]);
    assert_eq!(marked_by_hand(&app), 1);
    app.player.play_at(1);
    assert_eq!(app.player.current.as_ref().unwrap().title_text(), "Song 7");
    assert_eq!(marked_by_hand(&app), 0);
    app.player.enqueue(vec![track(8)]);
    app.jam = Some(Box::new(JamState::new(crate::jam::Role::Host, "Ana")));
    assert_eq!(marked_by_hand(&app), 0, "a jam names who added instead");
  }

  /// Titles of the rows the list builds in a column 340 wide and `height` tall.
  fn built(app: &App, height: f32, titles: &[usize]) -> Vec<usize> {
    fonts::load_for_tests();
    let settings = iced::Settings {
      default_font: fonts::UI,
      fonts: fonts::bytes(),
      ..iced::Settings::default()
    };
    let mut sim = iced_test::Simulator::with_size(
      settings,
      iced::Size::new(340.0, height),
      list(app, Roles::of(app)),
    );
    titles
      .iter()
      .copied()
      .filter(|index| sim.find(format!("Song {index}").as_str()).is_ok())
      .collect()
  }

  #[test]
  fn a_long_queue_builds_only_the_rows_on_screen() {
    let mut app = playing(2000);
    assert_eq!(built(&app, 600.0, &[0, 1, 5, 40, 1999]), [0, 1, 5]);
    let window = next_up_window(&app, 600.0);
    assert!(window.visible(app.player.queue.len()).len() < 30);
    let mut list = app.ui.list(LIST);
    list.scrolled(1000.0 * list.row_height, 600.0);
    app.ui.lists.insert(LIST, list);
    assert_eq!(built(&app, 600.0, &[1, 1001, 1005, 1999]), [1001, 1005]);
    // The queue shrinks under a list that can no longer scroll: the offset does not point past it.
    app.player.queue.truncate(4);
    assert_eq!(built(&app, 600.0, &[1, 2, 3]), [1, 2, 3]);
  }

  /// A jump further down the queue keeps every song in the list, heard or not.
  #[test]
  fn the_songs_before_the_one_that_plays_stay_listed() {
    let mut app = playing(8);
    app.player.play_at(6);
    let all: Vec<usize> = (0..8).collect();
    assert_eq!(built(&app, 900.0, &all), all);
    app.player.play_at(7);
    assert!(app.player.up_next().is_empty());
    assert_eq!(built(&app, 900.0, &all), all, "the last one too");
    app.player.queue.truncate(1);
    app.player.index = Some(0);
    assert!(nothing_queued(&app));
    assert!(built(&app, 900.0, &[0]).is_empty());
  }

  #[test]
  fn covers_are_asked_only_for_the_rows_of_the_shown_list() {
    let mut app = playing(2000);
    for (index, track) in app.player.queue.iter_mut().enumerate() {
      track.thumbnail = Some(format!("https://example.org/{index}.jpg"));
    }
    let mut urls = Vec::new();
    next_up_cover_urls(&app, &mut urls);
    assert!(urls.is_empty(), "the column shows the lyrics");
    app.settings.side_panel = SidePanel::Next;
    next_up_cover_urls(&app, &mut urls);
    assert!((1..60).contains(&urls.len()), "{}", urls.len());
  }

  #[test]
  fn the_songs_riff_chose_ask_for_their_covers_only_while_on_screen() {
    let mut app = playing(200);
    for (index, track) in app.player.queue.iter_mut().enumerate() {
      track.id = Some(format!("video{index:06}"));
      track.platform = Some("ytmusic".to_string());
    }
    app.settings.side_panel = SidePanel::Next;
    for origin in [Origin::Now, Origin::ForYou, Origin::Autoplay, Origin::Mix] {
      app.player.came_from(origin);
      let mut urls = Vec::new();
      next_up_cover_urls(&app, &mut urls);
      // Without an address of its own, that of its video.
      assert_eq!(urls[1], "https://i.ytimg.com/vi/video000001/hqdefault.jpg");
      assert!(urls.len() < 60, "{origin:?}: {}", urls.len());
      let wanted = app.wanted_images();
      assert!(
        urls
          .iter()
          .all(|url| wanted.contains(&ImageKey::new(url, SIZE_ROW)))
      );
    }
  }
}
