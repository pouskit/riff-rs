//! "Playlist detail" view `#view-playlist-detail` of Riff 44.1.1 (`index.html:716-762`, `app.js:13352-13450`,
//! `styles.css:5003-5230`, `9588-9596`, `9689-9693`): round back button, header (160 px cover, eyebrow, title and
//! description editable in place, track count, sort menu, buttons), search field, track list. The page
//! scrolls as one block and the `.hero-fx` glow of the cover goes behind the whole window (`screens::backdrop::hero_glow`).
//! Voir [`tokens::playlist_detail`].
//!
//! Deliberate deviation from Riff (requested by Hugo): the "Liked songs" page (`screens::liked`) reuses this page, with its name,
//! its description and its editable poster. [`Kind`] says which of the two is shown. Not applicable to favorites, the
//! delete button is hidden.

use super::chrome::{tip, tips};
use super::common::{
  action_pill, action_width, empty_hint, kept_actions_width, list_actions_fit, list_actions_shown,
  main_page, playlist_cover_url, track_row,
};
use super::home::{Roles, icon_pill};
use super::library::{hint, search_box};
use super::offline;
use super::right_panel::text_width;
use super::sidebar::liked_background;
use super::window_frame::overlay;
use crate::app::{App, Message};
use crate::blind_test::BlindMessage;
use crate::i18n::I18n;
use crate::images::{ImageKey, SIZE_HERO};
use crate::library::format_total_duration;
use crate::rule_lists::RulesMessage;
use crate::rules::Rules;
use crate::theme::tokens::home as page;
use crate::theme::tokens::playlist_detail as metrics;
use crate::theme::tokens::track_row::PITCH;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{ListId, ListRef, UiMessage};
use crate::ui_ids::named;
use crate::user_data::SortMode;
use crate::widgets::button::outline;
use crate::widgets::focus::focusable;
use iced::alignment::Vertical;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::text_input::{self, Status as InputStatus};
use iced::widget::{
  Column, Row, button, column, container, image, mouse_area, pin, responsive, row, space, stack,
  text, text_input as input,
};
use iced::{
  Background, Border, Color, ContentFit, Element, Fill, Font, Length, Padding, Point, Theme,
  border, mouse,
};

const TITLE_ID: &str = "playlist-title";
const DESCRIPTION_ID: &str = "playlist-description";
const SEARCH_ID: &str = "playlist-search";
const LIKED_SEARCH_ID: &str = "favorites-search";

/// Offset of the list in the scrolling page: padding, back button, header and search field.
#[must_use]
pub fn list_top() -> f32 {
  page::MAIN_TOP
    + metrics::BACK_SIZE
    + metrics::BACK_MARGIN
    + metrics::HEADER_HEIGHT
    + metrics::HEADER_MARGIN
    + metrics::SEARCH_HEIGHT
    + metrics::SEARCH_MARGIN
}

fn ui(message: UiMessage) -> Message {
  Message::Ui(message)
}

fn rgb(red: u8, green: u8, blue: u8) -> Color {
  Color::from_rgb8(red, green, blue)
}

/// Displayed page: the detail of a playlist or the liked tracks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
  Playlist,
  Liked,
}

impl Kind {
  const fn list(self) -> ListId {
    match self {
      Self::Playlist => ListId::Playlist,
      Self::Liked => ListId::Favorites,
    }
  }

  fn query(self, app: &App) -> &str {
    match self {
      Self::Playlist => &app.ui.playlist_query,
      Self::Liked => &app.ui.favorites_query,
    }
  }

  fn sort_mode(self, app: &App) -> SortMode {
    match self {
      Self::Playlist => app.data.playlist_sort,
      Self::Liked => app.data.favorites_sort,
    }
  }

  fn pick_cover(self) -> Message {
    ui(match self {
      Self::Playlist => UiMessage::PlaylistPickCover,
      Self::Liked => UiMessage::FavoritesPickCover,
    })
  }
}

/// What the page shows: values of the editable fields, cover, track count and duration.
struct Subject {
  kind: Kind,
  /// Playlist identifier (empty for liked tracks).
  id: String,
  /// Value of the name field, and label shown when it is empty.
  name: String,
  name_hint: String,
  description: String,
  cover: Option<String>,
  total: usize,
  seconds: f64,
  /// Rules of a smart playlist: `Some(true)` if a newer version wrote one of them.
  smart: Option<bool>,
}

/// 10 px left offset of the elements that are not editable fields (Riff's negative margin).
fn indent(element: Element<'_, Message>) -> Element<'_, Message> {
  container(element)
    .padding(Padding::ZERO.left(metrics::EDIT_PADDING_X))
    .into()
}

/// Sort label (`#playlist-sort-menu`, `index.html:726-728`).
const fn sort_label(mode: SortMode) -> &'static str {
  match mode {
    SortMode::Manual => "Manual order",
    SortMode::AddedDesc => "Date added (newest)",
    SortMode::AddedAsc => "Date added (oldest)",
  }
}

/// Total duration shown (`28 hr 7 min`) only if it is not zero (`app.js:13392-13395`).
pub(super) fn count_text(
  i18n: &I18n,
  total: usize,
  shown: usize,
  query: bool,
  seconds: f64,
) -> String {
  let duration = match format_total_duration(i18n, seconds) {
    text if text.is_empty() => text,
    text => format!(" \u{2022} {text}"),
  };
  let count = if query {
    i18n
      .t("{shown} of {total} tracks")
      .replace("{shown}", &shown.to_string())
      .replace("{total}", &total.to_string())
  } else {
    i18n.count(total, "1 track", "{count} tracks")
  };
  format!("{count}{duration}")
}

/// `#playlist-detail-title` and `#playlist-detail-desc`: editable in place, transparent 1.5 px border;
/// hover `on-surface` at 6 % and `outline` border at 35 %, focus `primary` border on `surface-container-high`.
fn edit_style(
  roles: Roles,
  value: Color,
  placeholder: Color,
) -> impl Fn(&Theme, InputStatus) -> text_input::Style {
  move |theme, status| {
    let (background, color) = match status {
      InputStatus::Focused { .. } => (roles.high, roles.primary),
      InputStatus::Hovered => (
        Color {
          a: metrics::EDIT_HOVER_SHARE,
          ..roles.on_surface
        },
        Color {
          a: metrics::EDIT_HOVER_BORDER_SHARE,
          ..roles.outline
        },
      ),
      _ => (Color::TRANSPARENT, Color::TRANSPARENT),
    };
    text_input::Style {
      background: Background::Color(background),
      border: Border {
        color,
        width: metrics::EDIT_BORDER,
        radius: metrics::EDIT_RADIUS.into(),
      },
      icon: roles.on_surface,
      placeholder,
      value,
      selection: theme.extended_palette().primary.weak.color,
    }
  }
}

/// Font, line height, colors and sizes of an editable field.
struct Field {
  font: Font,
  size: f32,
  line: f32,
  color: Color,
  hint_color: Color,
  box_height: f32,
  max_width: f32,
}

/// Editable field as wide as its text (`width: fit-content; max-width: 100%`). Its box overflows by 4 px at the top and
/// at the bottom and by 10 px on the left (Riff's negative margins): the caller shifts the neighbours, see [`view`].
fn editable<'a>(
  roles: Roles,
  id: &'static str,
  placeholder: &str,
  value: &str,
  field: Field,
  on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
  let Field {
    font,
    size,
    line,
    color,
    hint_color,
    box_height,
    max_width,
  } = field;
  let sides = metrics::EDIT_BORDER + metrics::EDIT_PADDING_X;
  let shown = if value.is_empty() { placeholder } else { value };
  let width = (text_width(shown, size, font) + 2.0 * sides + 2.0).min(max_width);
  let top = metrics::EDIT_BORDER + metrics::EDIT_PADDING_Y;
  input(placeholder, value)
    .id(id)
    .on_input(on_input)
    .font(font)
    .size(size)
    .line_height(LineHeight::Absolute(line.into()))
    .padding(Padding {
      top,
      right: sides,
      bottom: (box_height - top - line).max(0.0),
      left: sides,
    })
    .width(width)
    .style(edit_style(roles, color, hint_color))
    .into()
}

/// `.playlist-type-badge`: uppercase, weight 700, `letter-spacing: .08em` (one cell per letter).
fn badge<'a>(app: &App, roles: Roles, smart: bool) -> Element<'a, Message> {
  let letters = app
    .i18n
    .t(if smart { "Smart playlist" } else { "Playlist" })
    .to_uppercase()
    .chars()
    .map(|letter| {
      text(letter.to_string())
        .size(metrics::BADGE_TEXT)
        .font(fonts::BOLD)
        .color(roles.variant)
        .wrapping(Wrapping::None)
        .into()
    })
    .collect::<Vec<Element<'a, Message>>>();
  container(Row::from_vec(letters).spacing(metrics::BADGE_SPACING * metrics::BADGE_TEXT))
    .height(metrics::BADGE_HEIGHT)
    .align_y(Vertical::Center)
    .into()
}

/// `#playlist-detail-cover`: chosen image or first cover, otherwise the music note on `surface-container-high`
/// (the heart on the sidebar gradient for liked tracks). Click: choose an image; right click: menu.
fn cover<'a>(app: &App, roles: Roles, subject: &Subject) -> Element<'a, Message> {
  let handle = subject
    .cover
    .as_ref()
    .and_then(|url| app.images.get(&ImageKey::new(url, SIZE_HERO)).cloned());
  let content: Element<'a, Message> = match (handle, subject.kind) {
    (Some(handle), _) => image(handle)
      .width(metrics::COVER)
      .height(metrics::COVER)
      .content_fit(ContentFit::Cover)
      .border_radius(metrics::COVER_RADIUS)
      .into(),
    (None, Kind::Liked) => container(icons::glyph_px(icons::LIKED_HEART, metrics::COVER_ICON))
      .center(Length::Fixed(metrics::COVER))
      .style(move |_| {
        container::Style::default()
          .background(liked_background(roles.primary))
          .color(roles.on_primary)
          .border(border::rounded(metrics::COVER_RADIUS))
      })
      .into(),
    (None, Kind::Playlist) => container(icons::glyph_px(icons::ROW_FALLBACK, metrics::COVER_ICON))
      .center(Length::Fixed(metrics::COVER))
      .style(move |_| {
        container::Style::default()
          .background(roles.high)
          .color(roles.outline)
          .border(border::rounded(metrics::COVER_RADIUS))
      })
      .into(),
  };
  let pick = subject.kind.pick_cover();
  focusable(
    mouse_area(content)
      .interaction(mouse::Interaction::Pointer)
      .on_press(pick.clone()),
  )
  .on_activate(Some(pick))
  .on_context(|position| ui(UiMessage::CoverMenu(position)))
  .radius(metrics::COVER_RADIUS)
  .into()
}

/// `#btn-delete-playlist` : rond de 44 px, `error` sur `surface-container-high` ; survol `error-container`, calque de 8 %
/// and radius at 40 % (`styles.css:5169-5192`, `7501-7522`).
fn delete_button<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let scheme = &app.theme.scheme;
  let (error, container_fill, on_container) = (
    rgb(scheme.error.red, scheme.error.green, scheme.error.blue),
    rgb(
      scheme.error_container.red,
      scheme.error_container.green,
      scheme.error_container.blue,
    ),
    rgb(
      scheme.on_error_container.red,
      scheme.on_error_container.green,
      scheme.on_error_container.blue,
    ),
  );
  let side = metrics::DELETE_SIZE;
  let message = ui(UiMessage::PlaylistDelete);
  let widget =
    button(container(icons::glyph_px(icons::PL_DELETE, metrics::DELETE_ICON)).center(Fill))
      .padding(0)
      .width(side)
      .height(side)
      .style(move |theme, status| {
        let (fill, label, radius) = match status {
          button::Status::Hovered => (
            overlay(container_fill, roles.on_surface, 0.08),
            on_container,
            side * 0.4,
          ),
          button::Status::Pressed => (
            overlay(container_fill, roles.on_surface, 0.12),
            on_container,
            tokens::css(12.0),
          ),
          _ => (roles.high, error, side / 2.0),
        };
        button::Style {
          background: Some(Background::Color(fill)),
          text_color: label,
          border: outline(theme, status, radius),
          ..button::Style::default()
        }
      })
      .on_press(message.clone());
  tip(
    focusable(widget)
      .on_activate(Some(message))
      .radius(side / 2.0)
      .into(),
    app.i18n.t(tips::DELETE_PLAYLIST),
  )
}

/// `#playlist-sort-trigger`: `surface-container-highest`, label in weight 500 and arrow; open, the bottom corners go to 6 px.
fn sort_trigger<'a>(
  app: &App,
  roles: Roles,
  open: bool,
  mode: SortMode,
  width: f32,
) -> Element<'a, Message> {
  let message = ui(UiMessage::PlaylistSortOpen(!open));
  let radius = border::Radius {
    top_left: metrics::SORT_RADIUS,
    top_right: metrics::SORT_RADIUS,
    bottom_right: if open {
      metrics::SORT_OPEN_RADIUS
    } else {
      metrics::SORT_RADIUS
    },
    bottom_left: if open {
      metrics::SORT_OPEN_RADIUS
    } else {
      metrics::SORT_RADIUS
    },
  };
  let content = row![
    text(app.i18n.t(sort_label(mode)))
      .size(metrics::SORT_TEXT)
      .font(fonts::MEDIUM)
      .wrapping(Wrapping::None)
      .width(Fill),
    container(icons::glyph_px(
      if open {
        icons::PL_CHEVRON_UP
      } else {
        icons::PL_CHEVRON_DOWN
      },
      metrics::SORT_ARROW,
    ))
    .style(move |_| container::Style::default().color(roles.variant)),
  ]
  .spacing(metrics::SORT_GAP)
  .align_y(Vertical::Center);
  let widget = button(container(content).height(Fill).align_y(Vertical::Center))
    .padding(
      Padding::ZERO
        .left(metrics::SORT_PADDING_X)
        .right(metrics::SORT_PADDING_X),
    )
    .width(width)
    .height(metrics::SORT_HEIGHT)
    .style(move |theme, status| button::Style {
      background: Some(Background::Color(if status == button::Status::Hovered {
        roles.high
      } else {
        roles.highest
      })),
      text_color: roles.on_surface,
      border: Border {
        radius,
        ..outline(theme, status, 0.0)
      },
      ..button::Style::default()
    })
    .on_press(message.clone());
  focusable(widget)
    .on_activate(Some(message))
    .radius(metrics::SORT_RADIUS)
    .into()
}

/// "Edit rules" of a smart playlist, in the place and shape of the sort trigger, which its rules replace.
fn rules_button<'a>(app: &App, roles: Roles, id: &str, width: f32) -> Element<'a, Message> {
  let message = ui(UiMessage::Rules(RulesMessage::Edit(id.to_string())));
  let label = text(app.i18n.t("Edit rules"))
    .size(metrics::SORT_TEXT)
    .font(fonts::MEDIUM)
    .wrapping(Wrapping::None);
  let widget = button(container(label).center(Fill))
    .padding(0)
    .width(width)
    .height(metrics::SORT_HEIGHT)
    .style(move |theme, status| button::Style {
      background: Some(Background::Color(if status == button::Status::Hovered {
        roles.high
      } else {
        roles.highest
      })),
      text_color: roles.on_surface,
      border: outline(theme, status, metrics::SORT_RADIUS),
      ..button::Style::default()
    })
    .on_press(message.clone());
  named(
    "playlist-edit-rules",
    focusable(widget)
      .on_activate(Some(message))
      .radius(metrics::SORT_RADIUS),
  )
}

/// `#playlist-sort-menu`: three options, the current one in `primary`, hover `primary` at 18 %.
fn sort_menu<'a>(app: &App, roles: Roles, kind: Kind) -> Element<'a, Message> {
  let current = kind.sort_mode(app);
  let options = [SortMode::Manual, SortMode::AddedDesc, SortMode::AddedAsc]
    .into_iter()
    .map(|mode| {
      let selected = mode == current;
      let message = ui(match kind {
        Kind::Playlist => UiMessage::SetPlaylistSort(mode),
        Kind::Liked => UiMessage::SetFavoritesSort(mode),
      });
      let label = text(app.i18n.t(sort_label(mode)))
        .size(metrics::SORT_TEXT)
        .font(if selected { fonts::MEDIUM } else { fonts::UI })
        .wrapping(Wrapping::None);
      let widget = button(container(label).height(Fill).align_y(Vertical::Center))
        .padding(
          Padding::ZERO
            .left(metrics::OPTION_PADDING_X)
            .right(metrics::OPTION_PADDING_X),
        )
        .width(Fill)
        .height(metrics::OPTION_HEIGHT)
        .style(move |_, status| {
          let fill = if selected {
            Some(roles.primary)
          } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
            Some(Color {
              a: metrics::OPTION_HOVER_SHARE,
              ..roles.primary
            })
          } else {
            None
          };
          button::Style {
            background: fill.map(Background::Color),
            text_color: if selected {
              roles.on_primary
            } else {
              roles.on_surface
            },
            border: border::rounded(metrics::OPTION_RADIUS),
            ..button::Style::default()
          }
        })
        .on_press(message);
      Element::from(widget)
    });
  container(Column::with_children(options))
    .padding(metrics::MENU_PADDING)
    .width(metrics::SORT_WIDTH)
    .style(move |_| {
      container::Style::default()
        .background(Color {
          a: metrics::MENU_SHARE,
          ..roles.high
        })
        .border(border::rounded(metrics::MENU_RADIUS))
    })
    .into()
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let Some(playlist) = app
    .ui
    .playlist_id
    .as_deref()
    .and_then(|id| app.data.playlist(id))
  else {
    return empty_hint(app, "This playlist is empty");
  };
  page(
    app,
    Subject {
      kind: Kind::Playlist,
      id: playlist.id.clone().unwrap_or_default(),
      name: playlist.name.clone().unwrap_or_default(),
      name_hint: app.i18n.t("Untitled"),
      description: playlist.description.clone().unwrap_or_default(),
      cover: playlist_cover_url(playlist),
      total: playlist.tracks.len(),
      seconds: playlist
        .tracks
        .iter()
        .filter_map(|track| track.duration)
        .sum(),
      smart: playlist.rules.as_ref().map(Rules::from_newer_version),
    },
  )
}

/// Liked tracks page: the same header, with the name, description and poster saved in `UserData`.
#[must_use]
pub fn liked_view(app: &App) -> Element<'_, Message> {
  let fallback = app.i18n.t("Liked songs");
  page(
    app,
    Subject {
      kind: Kind::Liked,
      id: String::new(),
      name: app
        .data
        .liked_name
        .clone()
        .unwrap_or_else(|| fallback.clone()),
      name_hint: fallback,
      description: app.data.liked_description.clone().unwrap_or_default(),
      cover: app.data.liked_custom_cover().map(str::to_string),
      total: app.data.favorites.len(),
      seconds: app
        .data
        .favorites
        .iter()
        .filter_map(|track| track.duration)
        .sum(),
      smart: None,
    },
  )
}

fn page(app: &App, subject: Subject) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let kind = subject.kind;
  let list = kind.list();
  responsive(move |size| {
    let subject = &subject;
    let shown = app.list_len(list);
    let filtered = !kind.query(app).trim().is_empty();
    let content_height = list_top() + shown as f32 * PITCH + page::MAIN_BOTTOM;
    let overflow = content_height > size.height;

    // Available width for the text column, to bound the editable fields (`max-width: 100%`).
    let text_max = size.width
      - page::MAIN_LEFT
      - page::MAIN_RIGHT
      - if overflow { page::SCROLLBAR } else { 0.0 }
      - 2.0 * metrics::HEADER_PADDING_X
      - metrics::COVER
      - metrics::HEADER_GAP
      + metrics::EDIT_PADDING_X;
    let title_line = metrics::TITLE_TEXT * metrics::TITLE_LINE;
    let desc_line = metrics::DESC_TEXT * metrics::LINE;
    let edit_pad = 2.0 * (metrics::EDIT_BORDER + metrics::EDIT_PADDING_Y);
    let title = editable(
      roles,
      TITLE_ID,
      &subject.name_hint,
      &subject.name,
      Field {
        font: fonts::BOLD,
        size: metrics::TITLE_TEXT,
        line: title_line,
        color: roles.on_surface,
        hint_color: roles.outline,
        box_height: title_line + edit_pad,
        max_width: text_max,
      },
      move |name| {
        ui(match kind {
          Kind::Playlist => UiMessage::PlaylistRename(name),
          Kind::Liked => UiMessage::FavoritesRename(name),
        })
      },
    );
    let description = editable(
      roles,
      DESCRIPTION_ID,
      &app.i18n.t("Add a description..."),
      &subject.description,
      Field {
        font: fonts::UI,
        size: metrics::DESC_TEXT,
        line: desc_line,
        color: roles.variant,
        hint_color: Color {
          a: metrics::DESC_EMPTY_SHARE,
          ..roles.variant
        },
        box_height: metrics::DESC_MIN - metrics::DESC_TRIM + edit_pad,
        max_width: text_max,
      },
      move |text| {
        ui(match kind {
          Kind::Playlist => UiMessage::PlaylistDescription(text),
          Kind::Liked => UiMessage::FavoritesDescription(text),
        })
      },
    );
    let counted = count_text(&app.i18n, subject.total, shown, filtered, subject.seconds);
    let counted_width = text_width(&counted, metrics::COUNT_TEXT, fonts::UI);
    let count = text(counted)
      .size(metrics::COUNT_TEXT)
      .color(roles.variant)
      .wrapping(Wrapping::None);
    let delete = match kind {
      Kind::Playlist => metrics::DELETE_SIZE + metrics::ACTIONS_GAP,
      Kind::Liked => 0.0,
    };
    // "Radio", then "Shuffle" leave a narrow header; then the sort trigger narrows.
    let room = text_max - metrics::EDIT_PADDING_X;
    let gap = metrics::ACTIONS_GAP;
    // "Blind test" leaves after "Shuffle" and "Radio": the "..." menu has it then.
    let blind_width = action_width(app, "Blind test", false) + gap;
    let blind_fits =
      room - delete - kept_actions_width(app, gap) - metrics::SORT_MIN_WIDTH >= blind_width;
    let blind_width = if blind_fits { blind_width } else { 0.0 };
    let others = metrics::SORT_WIDTH + delete + blind_width;
    let shown_actions = list_actions_fit(app, room, gap, others);
    let sort_width = (room - kept_actions_width(app, gap) - delete - blind_width)
      .clamp(metrics::SORT_MIN_WIDTH, metrics::SORT_WIDTH);
    let sort = if subject.smart.is_some() {
      rules_button(app, roles, &subject.id, sort_width)
    } else {
      sort_trigger(
        app,
        roles,
        app.ui.playlist_sort_open,
        kind.sort_mode(app),
        sort_width,
      )
    };
    let actions_of = match kind {
      Kind::Playlist => ListRef::Playlist(subject.id.clone()),
      Kind::Liked => ListRef::Liked,
    };
    let blind_test = blind_fits.then(|| {
      let message = (subject.total > 0)
        .then(|| Message::BlindTest(BlindMessage::Start(Box::new(actions_of.clone()))));
      action_pill(
        roles,
        app.i18n.t("Blind test"),
        icons::MUSIC_NOTE,
        false,
        message,
      )
    });
    let buttons = list_actions_shown(
      app,
      roles,
      actions_of.clone(),
      subject.total > 0,
      blind_test.into_iter().collect(),
      shown_actions,
    )
    .spacing(metrics::ACTIONS_GAP);
    let actions = match kind {
      Kind::Playlist => row![sort, buttons, delete_button(app, roles)],
      // No delete button: liked tracks are not deleted.
      Kind::Liked => row![sort, buttons],
    }
    .spacing(metrics::ACTIONS_GAP)
    .align_y(Vertical::Center);
    let offline = offline::header_button(
      app,
      roles,
      actions_of,
      room - counted_width - metrics::ACTIONS_GAP,
    );
    // The button is taller than the line of the count: the gaps around give the difference back.
    let taller = (offline::BUTTON_HEIGHT - metrics::COUNT_HEIGHT) / 2.0;
    // Riff's negative margins are reproduced by removing 4 px from the gaps around the editable fields.
    let gap = metrics::META_GAP - metrics::EDIT_PADDING_Y;
    let meta = column![
      indent(badge(app, roles, subject.smart.is_some())),
      space().height(gap),
      title,
      space().height(metrics::META_GAP - 2.0 * metrics::EDIT_PADDING_Y),
      description,
      space().height(gap - taller),
      indent(
        container(
          row![count, offline]
            .spacing(metrics::ACTIONS_GAP)
            .align_y(Vertical::Center)
        )
        .height(offline::BUTTON_HEIGHT)
        .align_y(Vertical::Center)
        .into()
      ),
      space().height(metrics::META_GAP + metrics::ACTIONS_MARGIN + metrics::ACTIONS_EXTRA - taller),
      indent(
        container(actions)
          .height(metrics::ACTIONS_HEIGHT)
          .align_y(Vertical::Center)
          .into()
      ),
    ]
    .width(Fill);
    let header = container(
      row![cover(app, roles, subject), meta]
        .spacing(metrics::HEADER_GAP - metrics::EDIT_PADDING_X)
        .align_y(Vertical::Bottom),
    )
    .padding(Padding {
      top: metrics::HEADER_PADDING_TOP,
      right: metrics::HEADER_PADDING_X,
      bottom: metrics::HEADER_PADDING_BOTTOM,
      left: metrics::HEADER_PADDING_X,
    })
    .width(Fill);

    let back = row![tip(
      icon_pill(
        roles,
        icons::PL_BACK,
        metrics::BACK_ICON,
        metrics::BACK_SIZE,
        Message::Back,
      ),
      app.i18n.t(tips::BACK),
    )];
    let (search_label, search_id) = match kind {
      Kind::Playlist => ("Search in playlist...", SEARCH_ID),
      Kind::Liked => ("Search favorites...", LIKED_SEARCH_ID),
    };
    let mut body = Column::new()
      .width(Fill)
      .push(back)
      .push(space().height(metrics::BACK_MARGIN))
      .push(header)
      .push(space().height(metrics::HEADER_MARGIN))
      .push(search_box(
        roles,
        search_id,
        &app.i18n.t(search_label),
        kind.query(app),
        move |query| {
          ui(match kind {
            Kind::Playlist => UiMessage::PlaylistQuery(query),
            Kind::Liked => UiMessage::FavoritesQuery(query),
          })
        },
      ))
      .push(space().height(metrics::SEARCH_MARGIN));
    body = body.push(if shown == 0 {
      match kind {
        // `renderTracks`: the same empty message for "no favorite" and "no result" (`app.js:11436-11440`).
        Kind::Liked => hint(
          app,
          roles,
          "No favourites yet. Use the heart on a track to save it",
        ),
        Kind::Playlist => hint(
          app,
          roles,
          match subject.smart {
            Some(true) => "These rules come from a newer version of Riff.",
            Some(false) if subject.total == 0 => "No track matches these rules yet.",
            _ => "This playlist is empty",
          },
        ),
      }
    } else {
      crate::list_keys::keyed(
        app,
        list,
        app
          .ui
          .list(list)
          .window(shown, move |index| track_row(app, list, index)),
      )
      .into()
    });
    let mut layers = stack![body].width(Fill);
    if app.ui.playlist_sort_open {
      // The menu opens under the trigger: `top: calc(100% + 2px)`, on its width.
      let menu_x = metrics::HEADER_PADDING_X + metrics::COVER + metrics::HEADER_GAP;
      let menu_y = metrics::BACK_SIZE
        + metrics::BACK_MARGIN
        + metrics::HEADER_PADDING_TOP
        + metrics::CONTENT_HEIGHT
        - (metrics::ACTIONS_HEIGHT - metrics::SORT_HEIGHT) / 2.0
        + metrics::MENU_GAP;
      layers = layers
        .push(
          mouse_area(space().width(Fill).height(Fill))
            .on_press(ui(UiMessage::PlaylistSortOpen(false))),
        )
        .push(pin(sort_menu(app, roles, kind)).position(Point::new(menu_x, menu_y)));
    }
    main_page(roles, layers.into(), list.scroll_id(), overflow)
      .on_scroll(move |viewport| {
        let (offset, height) = (viewport.absolute_offset().y, viewport.bounds().height);
        ui(match kind {
          Kind::Playlist => UiMessage::PlaylistScrolled(offset, height),
          Kind::Liked => UiMessage::FavoritesScrolled(offset, height),
        })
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

  fn english() -> I18n {
    I18n::load("en", std::path::Path::new(""))
  }

  /// 07, 1920 x 1080: the search field covers 432 to 466 px, the first row starts around 480 px, the page at 97 px.
  #[test]
  fn the_list_starts_under_the_search_box() {
    assert!((list_top() + 97.0 - 480.0).abs() < 3.0, "{}", list_top());
  }

  #[test]
  fn the_count_shows_the_duration_only_when_known() {
    assert_eq!(
      count_text(&english(), 567, 567, false, 100_994.0),
      "567 tracks \u{2022} 28 hr 3 min"
    );
    assert_eq!(count_text(&english(), 0, 0, false, 0.0), "0 tracks");
    assert_eq!(
      count_text(&english(), 5, 2, true, 60.0),
      "2 of 5 tracks \u{2022} 1 min"
    );
  }

  #[test]
  fn every_sort_mode_has_a_label_of_riff() {
    assert_eq!(sort_label(SortMode::Manual), "Manual order");
    assert_eq!(sort_label(SortMode::AddedDesc), "Date added (newest)");
    assert_eq!(sort_label(SortMode::AddedAsc), "Date added (oldest)");
  }
}
