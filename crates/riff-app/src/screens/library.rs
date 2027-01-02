//! "My files" view `#view-local` of Riff 44.1.1:
//! header reduced to the two add buttons (title and
//! subtitle hidden), search field, album row, then the list of tracks or
//! the empty message. The page scrolls as one block. See [`tokens::local`].

use super::common::{
  TITLE_BLOCK, action_width, list_actions_fit, list_actions_shown, main_page, page_title, track_row,
};
use super::home::{Roles, primary_pill_style};
use super::search::{AlbumCard, album_card, albums_strip};
use super::window_frame::overlay;
use crate::app::{App, Message};
use crate::theme::tokens::home as page;
use crate::theme::tokens::local as metrics;
use crate::theme::tokens::search_results as card;
use crate::theme::tokens::track_row::PITCH;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{CardGrid, ListId, ListRef, UiMessage};
use crate::user_data::{SavedAlbum, Track};
use crate::widgets::button::outline;
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::LineHeight;
use iced::widget::text_input::{self, Status as InputStatus};
use iced::widget::{
  Column, button, column, container, responsive, row, sensor, space, stack, text,
  text_input as input,
};
use iced::{Background, Border, Color, Element, Fill, Padding, Point, Size, Theme};
use std::collections::HashMap;

const SEARCH_ID: &str = "local-search";
const PAGE_ID: &str = "list-local";

/// Name, artist of the first track, first cover found, track count.
pub type LocalAlbum = (String, String, Option<String>, usize);

/// Albums of the local files, in order of appearance (`Map` of `renderLocalFiles`). Read from
/// `ui.local_albums`, gathered when the library changes.
#[must_use]
pub fn local_albums(files: &[Track]) -> Vec<LocalAlbum> {
  let mut albums: Vec<LocalAlbum> = Vec::new();
  let mut index: HashMap<&str, usize> = HashMap::new();
  for track in files {
    let name = track.album.as_deref().unwrap_or("").trim();
    if name.is_empty() {
      continue;
    }
    let at = *index.entry(name).or_insert_with(|| {
      albums.push((
        name.to_string(),
        track.artist.clone().unwrap_or_default(),
        None,
        0,
      ));
      albums.len() - 1
    });
    let entry = &mut albums[at];
    entry.2 = entry.2.take().or_else(|| track.thumb_url());
    entry.3 += 1;
  }
  albums
}

/// Offset of the track list in the scrolling page: padding, title, header, search field and,
/// if any, album row.
#[must_use]
pub fn list_top(has_albums: bool) -> f32 {
  let mut top = page::MAIN_TOP
    + TITLE_BLOCK
    + metrics::BUTTON_HEIGHT
    + metrics::HEADER_MARGIN
    + metrics::SEARCH_HEIGHT
    + metrics::SEARCH_MARGIN;
  if has_albums {
    top += metrics::ALBUMS_HEIGHT + metrics::ALBUMS_MARGIN;
  }
  top
}

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

/// `.btn-outline-pill`: `surface-container-high`, `on-surface-variant` text; on hover `highest` at 8 %,
/// rayon de 18 px.
pub(super) fn outline_style(roles: Roles) -> impl Fn(&Theme, button::Status) -> button::Style {
  move |theme, status| {
    let (fill, label, radius) = match status {
      button::Status::Hovered => (
        overlay(roles.highest, roles.on_surface, 0.08),
        roles.on_surface,
        tokens::css(18.0),
      ),
      button::Status::Pressed => (
        overlay(roles.highest, roles.on_surface, 0.12),
        roles.on_surface,
        tokens::css(12.0),
      ),
      _ => (roles.high, roles.variant, tokens::radius::FULL),
    };
    let style = button::Style {
      background: Some(Background::Color(fill)),
      text_color: label,
      border: outline(theme, status, radius),
      ..button::Style::default()
    };
    roles.secondary(style, status)
  }
}

/// `.btn-pill-primary` or `.btn-outline-pill`: 16 px icon, label in weight 500.
fn pill<'a>(
  roles: Roles,
  label: String,
  glyph: &'a str,
  primary: bool,
  message: Message,
) -> Element<'a, Message> {
  let key_label = label.clone();
  let content = row![
    icons::glyph_px(glyph, metrics::BUTTON_ICON),
    text(label).size(metrics::BUTTON_TEXT).font(fonts::MEDIUM),
  ]
  .spacing(metrics::BUTTON_GAP)
  .align_y(Vertical::Center);
  let side = if primary {
    metrics::PRIMARY_PADDING_X
  } else {
    metrics::OUTLINE_PADDING_X
  };
  let widget = button(container(content).height(Fill).align_y(Vertical::Center))
    .padding(Padding::ZERO.left(side).right(side))
    .height(metrics::BUTTON_HEIGHT)
    .on_press(message.clone());
  let widget: Element<'a, Message> = if primary {
    focusable(widget.style(primary_pill_style(roles)))
      .ripple(&key_label, roles.on_primary, tokens::css(18.0))
      .on_activate(Some(message))
      .radius(tokens::css(18.0))
      .into()
  } else {
    focusable(widget.style(outline_style(roles)))
      .ripple(&key_label, roles.variant, tokens::css(18.0))
      .on_activate(Some(message))
      .radius(tokens::css(18.0))
      .into()
  };
  widget
}

/// A plain button: "Play", beside it, is the filled one of the page.
fn add_files<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  pill(
    roles,
    app.i18n.t("Add files"),
    icons::ADD,
    false,
    ui(UiMessage::PickFiles),
  )
}

fn add_folder<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  pill(
    roles,
    app.i18n.t("Add folder"),
    icons::LOCAL_ADD_FOLDER,
    false,
    ui(UiMessage::PickFolder),
  )
}

/// "Folders": menu of the followed folders, at the pointer.
fn folders<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let menu = |position| ui(UiMessage::FoldersMenu(position));
  let label = app.i18n.t("Folders");
  let key_label = label.clone();
  let content = row![
    icons::glyph_px(icons::FOLDER, metrics::BUTTON_ICON),
    text(label).size(metrics::BUTTON_TEXT).font(fonts::MEDIUM),
  ]
  .spacing(metrics::BUTTON_GAP)
  .align_y(Vertical::Center);
  // `on_press` only gives the button its hover: the focus wrapper takes the click, with its position.
  let widget = button(container(content).height(Fill).align_y(Vertical::Center))
    .padding(
      Padding::ZERO
        .left(metrics::OUTLINE_PADDING_X)
        .right(metrics::OUTLINE_PADDING_X),
    )
    .height(metrics::BUTTON_HEIGHT)
    .style(outline_style(roles))
    .on_press(menu(Point::ORIGIN));
  focusable(widget)
    .ripple(&key_label, roles.variant, tokens::css(18.0))
    .on_left_press(menu)
    .radius(tokens::css(18.0))
    .into()
}

/// Said in the margin under the header while folders are read: the list does not move.
fn under_header<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let reading = app.ui.folder_reading.is_running().then(|| {
    text(app.i18n.t("Reading your files…"))
      .size(metrics::READING_TEXT)
      .line_height(LineHeight::Absolute(metrics::HEADER_MARGIN.into()))
      .color(roles.outline)
  });
  container(reading)
    .height(metrics::HEADER_MARGIN)
    .width(Fill)
    .align_x(Horizontal::Right)
    .into()
}

/// `.view-search-box`: the pill is the field itself, `surface-container`, then `highest` on focus.
fn search_style(roles: Roles) -> impl Fn(&Theme, InputStatus) -> text_input::Style {
  move |theme, status| text_input::Style {
    background: Background::Color(if matches!(status, InputStatus::Focused { .. }) {
      roles.highest
    } else {
      roles.container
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

/// `.view-search-box` (`#local-search-box`, `#favorites-search-box`) : loupe de 16 px en `outline`, champ de 13 px.
pub(super) fn search_box<'a>(
  roles: Roles,
  id: &'static str,
  placeholder: &str,
  value: &str,
  on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
  let left = metrics::SEARCH_PADDING_X + tokens::css(metrics::SEARCH_ICON) + metrics::SEARCH_GAP;
  let field = input(placeholder, value)
    .id(id)
    .on_input(on_input)
    .size(metrics::SEARCH_TEXT)
    .line_height(LineHeight::Absolute(metrics::SEARCH_HEIGHT.into()))
    .padding(Padding {
      top: 0.0,
      right: metrics::SEARCH_PADDING_X,
      bottom: 0.0,
      left,
    })
    .style(search_style(roles));
  let glyph = container(
    container(icons::glyph_px(icons::SEARCH, metrics::SEARCH_ICON))
      .style(move |_| container::Style::default().color(roles.outline)),
  )
  .width(Fill)
  .height(Fill)
  .align_y(Vertical::Center)
  .padding(Padding::ZERO.left(metrics::SEARCH_PADDING_X));
  stack![field, glyph]
    .width(Fill)
    .height(metrics::SEARCH_HEIGHT)
    .into()
}

/// `.search-album-card` of local albums: subtitle "artist · N tracks".
fn albums_row<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  let albums = &app.ui.local_albums;
  if albums.is_empty() {
    return None;
  }
  let hovered = match app.ui.card_hover {
    Some((CardGrid::Local, index)) => Some(index),
    _ => None,
  };
  let count = albums.len();
  let strip = albums_strip(
    app,
    roles,
    "local-albums",
    count,
    app.ui.local_albums_scroll,
    |offset| ui(UiMessage::LocalAlbumsScrolled(offset)),
    move |range| {
      albums
        .iter()
        .enumerate()
        .skip(range.start)
        .take(range.len())
        .map(|(index, (name, artist, cover, tracks))| {
          let count = app.i18n.count(*tracks, "1 track", "{count} tracks");
          let sub = if artist.is_empty() {
            count
          } else {
            format!("{} \u{b7} {count}", app.i18n.name(artist))
          };
          album_card(
            app,
            roles,
            AlbumCard {
              cover: cover.as_deref(),
              title: app.i18n.name(name).to_string(),
              sub,
              side: card::CARD_WIDTH,
              hovered: hovered == Some(index),
              inset: (card::ROW_PADDING_TOP, card::ROW_PADDING_BOTTOM),
              open: ui(UiMessage::OpenLocalAlbum(name.clone())),
              play: None,
              list: Some(ListRef::Album(Box::new(SavedAlbum {
                id: Some(format!("local_alb_{name}")),
                title: Some(name.clone()),
                artist: Some(artist.clone()).filter(|artist| !artist.is_empty()),
                cover: cover.clone(),
                kind: Some("Local Album".to_string()),
                ..SavedAlbum::default()
              }))),
              round: false,
              enter: ui(UiMessage::CardHover(CardGrid::Local, index, true)),
              exit: ui(UiMessage::CardHover(CardGrid::Local, index, false)),
            },
          )
        })
        .collect()
    },
  );
  // The strip reports no size of its own: the sensor gives the width the covers are asked for.
  Some(
    sensor(strip)
      .on_show(strip_resized)
      .on_resize(strip_resized)
      .into(),
  )
}

fn strip_resized(size: Size) -> Message {
  ui(UiMessage::LocalAlbumsResized(size.width))
}

/// `.empty-hint` text only.
pub(super) fn hint<'a>(app: &App, roles: Roles, key: &str) -> Element<'a, Message> {
  container(
    text(app.i18n.t(key))
      .size(card::HINT_TEXT)
      .color(roles.outline),
  )
  .padding([card::HINT_PADDING_Y, 0.0])
  .width(Fill)
  .align_x(Horizontal::Center)
  .into()
}

/// Empty library: message, then the two add buttons.
fn empty<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let buttons = row![add_files(app, roles), add_folder(app, roles)]
    .spacing(metrics::EMPTY_BUTTONS_GAP)
    .align_y(Vertical::Center);
  container(
    column![
      text(app.i18n.t("No local tracks in library yet."))
        .size(card::HINT_TEXT)
        .color(roles.outline),
      buttons
    ]
    .spacing(metrics::EMPTY_GAP)
    .align_x(Horizontal::Center),
  )
  .padding([card::HINT_PADDING_Y, 0.0])
  .width(Fill)
  .align_x(Horizontal::Center)
  .into()
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  responsive(move |size| {
    let total = app.data.local_files.len();
    let shown = app.list_len(ListId::Local);
    let albums = albums_row(app, roles);
    let followed = !app.data.local_folders.is_empty();
    let folders_width = if followed {
      action_width(app, "Folders", false) + metrics::HEADER_GAP
    } else {
      0.0
    };
    let shown_actions = list_actions_fit(
      app,
      size.width - page::MAIN_LEFT - page::MAIN_RIGHT - page::SCROLLBAR,
      metrics::LIST_BUTTONS_GAP,
      action_width(app, "Add files", false)
        + action_width(app, "Add folder", false)
        + folders_width
        + 3.0 * metrics::HEADER_GAP,
    );
    let actions = list_actions_shown(
      app,
      roles,
      ListRef::Local,
      shown > 0,
      Vec::new(),
      shown_actions,
    );
    let title = page_title(
      app.i18n.t("My files"),
      app.i18n.count(total, "1 file", "{count} files"),
    );
    let mut page = Column::new().width(Fill).push(title).push(
      row![
        actions.spacing(metrics::LIST_BUTTONS_GAP),
        space().width(Fill),
        followed.then(|| folders(app, roles)),
        add_files(app, roles),
        add_folder(app, roles)
      ]
      .spacing(metrics::HEADER_GAP)
      .align_y(Vertical::Center),
    );
    page = page
      .push(under_header(app, roles))
      .push(search_box(
        roles,
        SEARCH_ID,
        &app.i18n.t("Search my files..."),
        &app.ui.local_query,
        |query| ui(UiMessage::LocalQuery(query)),
      ))
      .push(space().height(metrics::SEARCH_MARGIN));
    let has_albums = albums.is_some();
    if let Some(albums) = albums {
      page = page
        .push(albums)
        .push(space().height(metrics::ALBUMS_MARGIN));
    }
    let list: Element<'_, Message> = if total == 0 {
      empty(app, roles)
    } else if shown == 0 {
      hint(
        app,
        roles,
        "Your library is empty. Add some music to get started",
      )
    } else {
      crate::list_keys::keyed(
        app,
        ListId::Local,
        app
          .ui
          .list(ListId::Local)
          .window(shown, move |index| track_row(app, ListId::Local, index)),
      )
      .into()
    };
    page = page.push(list);
    let content_height = list_top(has_albums) + shown as f32 * PITCH + page::MAIN_BOTTOM;
    main_page(roles, page.into(), PAGE_ID, content_height > size.height)
      .on_scroll(|viewport| {
        ui(UiMessage::LocalScrolled(
          viewport.absolute_offset().y,
          viewport.bounds().height,
        ))
      })
      .into()
  })
  .width(Fill)
  .height(Fill)
  .into()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn track(album: &str, artist: &str, cover: Option<&str>) -> Track {
    Track {
      album: Some(album.into()),
      artist: Some(artist.into()),
      thumbnail: cover.map(str::to_string),
      ..Track::default()
    }
  }

  #[test]
  fn tracks_are_grouped_by_album_with_the_first_cover() {
    let albums = local_albums(&[
      track("X", "A", None),
      track("X", "A", Some("c")),
      track(" ", "A", None),
      track("Y", "A", None),
    ]);
    assert_eq!(albums.len(), 2);
    assert_eq!(
      albums[0],
      ("X".to_string(), "A".to_string(), Some("c".to_string()), 2)
    );
  }

  /// `Map` of Riff: the order is that of first appearance, not alphabetical order.
  #[test]
  fn albums_keep_the_order_of_first_appearance() {
    let albums = local_albums(&[
      track("Zebra", "A", None),
      track("Alpha", "A", None),
      track("Zebra", "B", None),
    ]);
    let names: Vec<_> = albums.iter().map(|album| album.0.as_str()).collect();
    assert_eq!(names, ["Zebra", "Alpha"]);
    assert_eq!(albums[0].1, "A", "artist of the first track");
    assert_eq!(albums[0].3, 2);
  }

  #[test]
  fn six_tracks_give_the_same_albums_counts_and_first_cover() {
    let albums = local_albums(&[
      track("B", "X", None),
      track("A", "Y", Some("a1")),
      track(" B ", "Z", Some("b1")),
      track("", "Y", Some("none")),
      track("A", "W", Some("a2")),
      track("B", "X", Some("b2")),
    ]);
    assert_eq!(
      albums,
      [
        ("B".to_string(), "X".to_string(), Some("b1".to_string()), 3),
        ("A".to_string(), "Y".to_string(), Some("a1".to_string()), 2),
      ]
    );
  }

  #[test]
  fn the_album_row_exists_only_when_a_track_has_an_album() {
    assert!(local_albums(&[]).is_empty());
    assert!(local_albums(&[Track::default(), track(" ", "A", None)]).is_empty());
    assert!(!local_albums(&[Track::default(), track("X", "A", None)]).is_empty());
  }

  /// 04e, 1920 x 1080: under the title, the search field ends at 205 px, the page starts at 97 px.
  #[test]
  fn the_list_starts_under_the_search_box_and_the_album_row() {
    let bare = list_top(false);
    assert!((bare - TITLE_BLOCK + 97.0 - 220.0).abs() < 2.0, "{bare}");
    let with = list_top(true);
    assert!((with - bare - (metrics::ALBUMS_HEIGHT + metrics::ALBUMS_MARGIN)).abs() < 0.01);
  }
}
