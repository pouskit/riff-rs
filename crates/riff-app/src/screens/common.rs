//! Common screen elements: covers, cards, track rows.

use super::chrome::{tip, tips};
use super::home::{Roles, blend, explicit_badge, primary_pill_style, row_icon_pill};
use super::library::outline_style;
use super::right_panel::{ellipsize, text_width};
use crate::app::{App, Message};
use crate::i18n::I18n;
use crate::images::{ImageKey, SIZE_CARD, SIZE_HERO, SIZE_ROW};
use crate::library::local_file_path;
use crate::library::{ArtistToken, format_duration, split_artist_tokens, split_artists};
use crate::motion::ControlKey;
use crate::theme::tokens::artist;
use crate::theme::tokens::local as pills;
use crate::theme::tokens::track_row as metrics;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{ListCommand, ListId, ListRef, ROW_HEIGHT, TrackCommand, UiMessage};
use crate::ui_ids::named;
use crate::user_data::{Playlist, SavedAlbum, SortMode, Track};
use crate::widgets::button::{text_style, tonal_style};
use crate::widgets::focus::focusable;
use crate::widgets::hover;
use crate::widgets::list_focus::RowMark;
use crate::widgets::view_transition::view_transition;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{
  Column, Row, button, column, container, image, keyed_column, mouse_area, responsive, row,
  scrollable, space, text,
};
use iced::{
  Background, Border, Color, ContentFit, Element, Fill, Length, Point, Theme, border, mouse,
};

pub(super) const CARD_WIDTH: f32 = 148.0;
pub const SIZE_DETAIL: f32 = 200.0;

/// Share of `on-surface` in the `--hl` layer of a setting row at the view instant: `.setting-item:hover { --hl: 4% }`
/// (`tokens::touch::SETTING_HOVER_SHARE`), animated in `.18s ease` by `ControlHover`.
#[must_use]
pub fn setting_hl(key: ControlKey) -> f32 {
  tokens::touch::SETTING_HOVER_SHARE * crate::motion::view_mix(key).color
}

/// Background of a setting row: `base` (rest background) under the `on-surface` layer of `--hl`.
#[must_use]
pub fn setting_fill(on_surface: Color, base: Color, key: ControlKey) -> Color {
  let share = setting_hl(key);
  if share > 0.0 {
    blend(on_surface, base, share)
  } else {
    base
  }
}

/// Pointer enter and exit of a setting row: instants of the animated hover (`ControlHover`). Omit for a row
/// `.is-disabled` (`pointer-events: none`, `styles.css:3502-3506`).
pub fn setting_hover<'a>(
  key: ControlKey,
  row: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
  hover::area(key, Message::Ui, row).into()
}

pub fn placeholder_style(theme: &Theme) -> container::Style {
  container::Style::default()
    .background(theme.extended_palette().background.weak.color)
    .border(border::rounded(8))
}

/// Cover at displayed size `display`, decoded at `size`. Absent or not loaded yet: a flat color.
pub fn cover<'a>(
  app: &App,
  url: Option<&str>,
  display: f32,
  size: u32,
  round: bool,
) -> Element<'a, Message> {
  let radius = if round { display / 2.0 } else { 8.0 };
  let handle = url.and_then(|url| app.images.get(&ImageKey::new(url, size)));
  match handle {
    Some(handle) => image(handle.clone())
      .width(Length::Fixed(display))
      .height(Length::Fixed(display))
      .content_fit(ContentFit::Cover)
      .border_radius(radius)
      .into(),
    None => container(space())
      .width(Length::Fixed(display))
      .height(Length::Fixed(display))
      .style(move |theme: &Theme| placeholder_style(theme).border(border::rounded(radius)))
      .into(),
  }
}

/// Large cover of a page.
pub fn big_cover<'a>(
  app: &App,
  url: Option<String>,
  display: f32,
  round: bool,
) -> Element<'a, Message> {
  cover(app, url.as_deref(), display, SIZE_HERO, round)
}

/// Cover made of 4 images of a mix.
pub fn grid_cover<'a>(app: &App, urls: &[String], display: f32) -> Element<'a, Message> {
  let side = (display - 4.0) / 2.0;
  let cell = |index: usize| {
    cover(
      app,
      urls.get(index).map(String::as_str),
      side,
      SIZE_CARD,
      false,
    )
  };
  column![
    row![cell(0), cell(1)].spacing(4),
    row![cell(2), cell(3)].spacing(4)
  ]
  .spacing(4)
  .into()
}

/// Cover of a playlist: chosen image, otherwise first cover (`renderPlaylistCover`).
#[must_use]
pub fn playlist_cover_url(playlist: &Playlist) -> Option<String> {
  playlist
    .cover
    .as_deref()
    .map(str::trim)
    .filter(|cover| !cover.is_empty())
    .map(str::to_string)
    .or_else(|| playlist.tracks.iter().find_map(Track::thumb_url))
}

/// Title and subtitle of a screen.
pub fn title_line<'a>(title: String, subtitle: String) -> Element<'a, Message> {
  column![text(title).size(26), text(subtitle).size(13)]
    .spacing(2)
    .width(Fill)
    .into()
}

pub fn section_title<'a>(title: String) -> Element<'a, Message> {
  text(title)
    .size(tokens::text::SECTION_TITLE)
    .font(fonts::BOLD)
    .into()
}

/// Centered message of an empty list.
pub fn empty_hint<'a>(app: &App, key: &str) -> Element<'a, Message> {
  container(text(app.i18n.t(key)).size(14))
    .center_x(Fill)
    .padding(32)
    .into()
}

/// Bouton bascule.
pub fn chip<'a>(label: String, selected: bool, message: Message) -> Element<'a, Message> {
  let entry = button(text(label).size(13))
    .padding([6, 14])
    .style(if selected { tonal_style } else { text_style })
    .on_press(message.clone());
  focusable(entry)
    .on_activate(Some(message))
    .radius(20.0)
    .into()
}

/// Sort choice: manual, newest, oldest.
pub fn sort_chips<'a>(
  app: &App,
  current: SortMode,
  on_select: fn(SortMode) -> Message,
) -> Element<'a, Message> {
  let entry =
    |label: &str, mode: SortMode| chip(app.i18n.t(label), current == mode, on_select(mode));
  row![
    entry("Manual order", SortMode::Manual),
    entry("Date added (newest)", SortMode::AddedDesc),
    entry("Date added (oldest)", SortMode::AddedAsc),
  ]
  .spacing(4)
  .into()
}

/// Card content.
pub struct Card {
  pub cover: Option<String>,
  pub title: String,
  pub sub: String,
  pub round: bool,
  pub message: Message,
}

fn card_body<'a>(app: &App, card: Card) -> (iced::widget::Button<'a, Message>, Message) {
  let message = card.message;
  let body = column![
    cover(
      app,
      card.cover.as_deref(),
      CARD_WIDTH - 16.0,
      SIZE_CARD,
      card.round
    ),
    text(card.title)
      .size(tokens::text::CARD_TITLE)
      .wrapping(text::Wrapping::None)
      .width(Fill),
    text(card.sub)
      .size(tokens::text::SUBTITLE)
      .wrapping(text::Wrapping::None)
      .width(Fill),
  ]
  .spacing(4)
  .clip(true);
  (
    button(body)
      .padding(8)
      .width(CARD_WIDTH)
      .style(text_style)
      .on_press(message.clone()),
    message,
  )
}

/// Opacity of a list button with nothing to act on.
const DIMMED: f32 = 0.38;

/// A button of [`list_actions`] and of the best search result; without message, dimmed.
pub(super) fn action_pill<'a>(
  roles: Roles,
  label: String,
  glyph: &'static str,
  primary: bool,
  message: Option<Message>,
) -> Element<'a, Message> {
  let key_label = label.clone();
  let content = row![
    icons::glyph_px(glyph, pills::BUTTON_ICON),
    text(label)
      .size(pills::BUTTON_TEXT)
      .font(fonts::MEDIUM)
      .wrapping(Wrapping::None),
  ]
  .spacing(pills::BUTTON_GAP)
  .align_y(Vertical::Center);
  let side = if primary {
    pills::PRIMARY_PADDING_X
  } else {
    pills::OUTLINE_PADDING_X
  };
  let filled = primary_pill_style(roles);
  let outlined = outline_style(roles);
  let widget = button(container(content).height(Fill).align_y(Vertical::Center))
    .padding(iced::Padding::ZERO.left(side).right(side))
    .height(pills::BUTTON_HEIGHT)
    .on_press_maybe(message.clone())
    .style(move |theme: &Theme, status| {
      let mut style = if primary {
        filled(theme, status)
      } else {
        outlined(theme, status)
      };
      if status == button::Status::Disabled {
        style.background = style.background.map(|fill| fill.scale_alpha(DIMMED));
        style.text_color = style.text_color.scale_alpha(DIMMED);
      }
      style
    });
  let radius = tokens::css(18.0);
  let ink = if primary {
    roles.on_primary
  } else {
    roles.variant
  };
  match message {
    Some(message) => focusable(widget)
      .ripple(&key_label, ink, radius)
      .on_activate(Some(message))
      .radius(radius)
      .into(),
    None => widget.into(),
  }
}

/// Right click, Menu key or "..." button of a whole list.
pub(super) fn list_context(list: ListRef) -> impl Fn(Point) -> Message + Clone {
  move |position| Message::Ui(UiMessage::ListMenu(Box::new(list.clone()), position))
}

/// "Play", "Shuffle", "Radio" and "..." of a whole list, with the other buttons of the page (`more`) before "...".
/// Not `ready` (empty or loading), the first three are dimmed; the menu stays.
pub(super) fn list_actions<'a>(
  app: &App,
  roles: Roles,
  list: ListRef,
  ready: bool,
  more: Vec<Element<'a, Message>>,
) -> Row<'a, Message> {
  list_actions_shown(app, roles, list, ready, more, (true, true))
}

/// Width of an [`action_pill`].
pub(super) fn action_width(app: &App, label: &str, primary: bool) -> f32 {
  let side = if primary {
    pills::PRIMARY_PADDING_X
  } else {
    pills::OUTLINE_PADDING_X
  };
  let label = text_width(&app.i18n.t(label), pills::BUTTON_TEXT, fonts::MEDIUM);
  2.0 * side + pills::BUTTON_ICON + pills::BUTTON_GAP + label
}

/// Width of "Play" and "...", which stay in every list header, each with its gap.
pub(super) fn kept_actions_width(app: &App, gap: f32) -> f32 {
  action_width(app, "Play", true) + pills::BUTTON_HEIGHT + 2.0 * gap
}

/// Whether "Shuffle" and "Radio" fit in a list header `room` wide, beside `others`: its own buttons and their gaps.
/// "Radio" leaves first.
pub(super) fn list_actions_fit(app: &App, room: f32, gap: f32, others: f32) -> (bool, bool) {
  let free = room - others - kept_actions_width(app, gap);
  let shuffle = action_width(app, "Shuffle", false) + gap;
  let radio = action_width(app, "Radio", false) + gap;
  (free >= shuffle, free >= shuffle + radio)
}

/// [`list_actions`] without "Shuffle" or "Radio" where they do not fit: the "..." menu has both.
pub(super) fn list_actions_shown<'a>(
  app: &App,
  roles: Roles,
  list: ListRef,
  ready: bool,
  more: Vec<Element<'a, Message>>,
  (shuffle, radio): (bool, bool),
) -> Row<'a, Message> {
  let action = |label: &str, glyph, primary, command| {
    let message = ready.then(|| Message::Ui(UiMessage::List(Box::new(list.clone()), command)));
    action_pill(roles, app.i18n.t(label), glyph, primary, message)
  };
  let mut buttons = Row::new()
    .align_y(Vertical::Center)
    .push(action("Play", icons::PL_PLAY, true, ListCommand::Play))
    .push(shuffle.then(|| action("Shuffle", icons::SHUFFLE, false, ListCommand::Shuffle)))
    .push(radio.then(|| action("Radio", icons::RADIO, false, ListCommand::Radio)))
    .extend(more);
  let menu = list_context(list);
  let side = pills::BUTTON_HEIGHT;
  // `on_press` only gives the button its hover: the focus wrapper takes the click, with its position.
  let dots = button(container(icons::glyph_px(icons::MORE, pills::BUTTON_ICON)).center(Fill))
    .padding(0)
    .width(side)
    .height(side)
    .style(outline_style(roles))
    .on_press(menu(Point::ORIGIN));
  let dots = focusable(dots)
    .on_left_press(menu.clone())
    .on_context(menu)
    .radius(side / 2.0);
  buttons = buttons.push(tip(named("list-more", dots), app.i18n.t("More options")));
  buttons
}

/// Carte d'album, d'artiste ou de piste.
pub fn card<'a>(app: &App, card: Card) -> Element<'a, Message> {
  let (entry, message) = card_body(app, card);
  focusable(entry)
    .on_activate(Some(message))
    .radius(12.0)
    .into()
}

/// Card with context menu.
pub fn card_with_context<'a>(
  app: &App,
  card: Card,
  on_context: impl Fn(Point) -> Message + 'a,
) -> Element<'a, Message> {
  let (entry, message) = card_body(app, card);
  focusable(entry)
    .on_activate(Some(message))
    .on_context(on_context)
    .radius(12.0)
    .into()
}

/// Row of cards scrolling horizontally.
pub fn cards_row<'a>(
  cards: impl IntoIterator<Item = Element<'a, Message>>,
) -> Element<'a, Message> {
  let items: Vec<Element<'a, Message>> = cards.into_iter().collect();
  scrollable(
    Row::from_vec(items)
      .spacing(4)
      .padding(iced::Padding::ZERO.bottom(12)),
  )
  .direction(scrollable::Direction::Horizontal(
    scrollable::Scrollbar::new().width(4).scroller_width(4),
  ))
  .width(Fill)
  .into()
}

/// Cards that wrap onto the next line.
pub fn wrap_cards<'a>(cards: Vec<Element<'a, Message>>) -> Element<'a, Message> {
  Row::from_vec(cards).spacing(4).wrap().into()
}

/// Grille d'albums.
pub fn album_grid<'a>(
  app: &App,
  albums: &[SavedAlbum],
  open: impl Fn(usize) -> Message,
) -> Element<'a, Message> {
  let cards = albums.iter().enumerate().map(|(index, album)| {
    let sub: Vec<&str> = [
      album.kind.as_deref().unwrap_or("Album"),
      app.i18n.name(album.artist.as_deref().unwrap_or("")),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect();
    card_with_context(
      app,
      Card {
        cover: album.cover.clone(),
        title: app
          .i18n
          .name(album.title.as_deref().unwrap_or(""))
          .to_string(),
        sub: sub.join(" · "),
        round: false,
        message: open(index),
      },
      list_context(ListRef::Album(Box::new(album.clone()))),
    )
  });
  wrap_cards(cards.collect())
}

/// Clickable artists, separated by commas.
pub fn artist_links<'a>(
  i18n: &I18n,
  raw: &str,
  size: f32,
  open: impl Fn(String) -> Message,
) -> Element<'a, Message> {
  let names = split_artists(raw);
  let last = names.len().saturating_sub(1);
  let parts = names.into_iter().enumerate().map(|(index, name)| {
    let shown = i18n.name(&name);
    let label = if index < last {
      format!("{shown},")
    } else {
      shown.to_string()
    };
    mouse_area(text(label).size(size).wrapping(text::Wrapping::None))
      .interaction(mouse::Interaction::Pointer)
      .on_press(open(name))
      .into()
  });
  Row::with_children(parts).spacing(4).clip(true).into()
}

/// Buttons of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
  Share,
  Favorite,
  Art,
  AddToPlaylist,
  Download,
  RemoveLocal,
  RemoveFromPlaylist,
}

impl RowAction {
  pub fn command(self) -> TrackCommand {
    match self {
      Self::Share => TrackCommand::Share,
      Self::Favorite => TrackCommand::ToggleFavorite,
      Self::Art => TrackCommand::Art,
      Self::AddToPlaylist => TrackCommand::AddToPlaylist,
      Self::Download => TrackCommand::Download,
      Self::RemoveLocal => TrackCommand::RemoveLocal,
      Self::RemoveFromPlaylist => TrackCommand::RemoveFromPlaylist,
    }
  }
}

/// Buttons of a row in Riff's order (`createTrackRow`): share, favorite, cover and banner, add to a
/// playlist, then download or removal of the files, then removal from the playlist.
pub fn row_actions(list: ListId, track: &Track) -> Vec<RowAction> {
  let local = list == ListId::Local || track.is_local();
  let mut actions = vec![
    RowAction::Share,
    RowAction::Favorite,
    RowAction::Art,
    RowAction::AddToPlaylist,
    if local {
      RowAction::RemoveLocal
    } else {
      RowAction::Download
    },
  ];
  if list == ListId::Playlist {
    actions.push(RowAction::RemoveFromPlaylist);
  }
  actions
}

/// Visible buttons of a row: `.track-row .track-row-actions > button:not(.btn-fav):not(.btn-remove-from-queue)`
/// is hidden (`styles.css:10013`). The other actions go through the context menu.
const fn shown_in_row(action: RowAction) -> bool {
  matches!(action, RowAction::Favorite)
}

/// i18n key of the tooltip of a row button: the favorite follows its state.
const fn row_action_key(action: RowAction, favorite: bool) -> &'static str {
  match action {
    RowAction::Favorite => tips::favorite(favorite),
    _ => "Remove",
  }
}

/// Row number: `index + 1`, or `track.no` in an album (`app.js:11198`).
fn row_number(list: ListId, track: &Track, index: usize) -> usize {
  let album_no = (list == ListId::Album)
    .then(|| track.extra.get("no").and_then(serde_json::Value::as_u64))
    .flatten();
  album_no.map_or(index + 1, |no| no as usize)
}

fn row_line<'a>(label: String, size: f32, font: iced::Font, color: Color) -> Element<'a, Message> {
  text(label)
    .size(size)
    .font(font)
    .color(color)
    .line_height(LineHeight::Relative(tokens::home::H2_LINE))
    .wrapping(Wrapping::None)
    .into()
}

/// `.sp-playing-bars`: four bars of height `heights` (fractions of 14 px, `App::bar_heights`), in place of the current track number.
fn playing_bars<'a>(roles: Roles, heights: [f32; 4]) -> Element<'a, Message> {
  let bar = |height: f32| {
    container(space())
      .width(metrics::BAR_WIDTH)
      .height(metrics::BARS_HEIGHT * height)
      .style(move |_| {
        container::Style::default()
          .background(roles.primary)
          .border(border::rounded(tokens::css(1.0)))
      })
  };
  container(
    row![
      bar(heights[0]),
      bar(heights[1]),
      bar(heights[2]),
      bar(heights[3])
    ]
    .spacing(metrics::BAR_GAP),
  )
  .width(metrics::BARS_WIDTH)
  .height(metrics::BARS_HEIGHT)
  .align_x(Horizontal::Center)
  .align_y(Vertical::Bottom)
  .into()
}

const FADED_COVER: f32 = 0.35;

/// `.track-row-thumb-wrap`: fallback icon under the image, `surface-container-high`.
fn row_thumb<'a>(
  app: &App,
  roles: Roles,
  url: Option<&str>,
  side: f32,
  radius: f32,
  opacity: f32,
) -> Element<'a, Message> {
  let handle = url.and_then(|url| app.images.get(&ImageKey::new(url, SIZE_ROW)));
  let content: Element<'a, Message> = match handle {
    Some(handle) => image(handle.clone())
      .width(side)
      .height(side)
      .content_fit(ContentFit::Cover)
      .border_radius(radius)
      .opacity(opacity)
      .into(),
    None => icons::glyph_px(icons::ROW_FALLBACK, metrics::THUMB_ICON),
  };
  container(content)
    .width(side)
    .height(side)
    .align_x(Horizontal::Center)
    .align_y(Vertical::Center)
    .clip(true)
    .style(move |_| {
      container::Style::default()
        .background(roles.high)
        .color(roles.outline)
        .border(border::rounded(radius))
    })
    .into()
}

/// `.track-row-artist-wrap`: explicit badge then one link per artist (`renderClickableArtists`),
/// separated by `, ` at 75 % opacity (`.artist-sep`, `styles.css:1743`). `what`: a word said before the artists.
fn row_artist<'a>(
  i18n: &I18n,
  roles: Roles,
  track: &Track,
  explicit: bool,
  what: Option<String>,
  list: ListId,
  index: usize,
  size: f32,
) -> Element<'a, Message> {
  let mut wrap = Row::new().align_y(Vertical::Center);
  if explicit {
    wrap = wrap
      .push(explicit_badge(roles))
      .push(space().width(metrics::BADGE_GAP));
  }
  if let Some(what) = what {
    wrap = wrap.push(row_line(
      format!("{what} \u{2022} "),
      size,
      fonts::UI,
      roles.variant,
    ));
  }
  for token in split_artist_tokens(&track.artist_text()) {
    match token {
      ArtistToken::Sep(separator) => {
        wrap = wrap.push(row_line(
          separator,
          size,
          fonts::UI,
          Color {
            a: 0.75,
            ..roles.variant
          },
        ));
      }
      ArtistToken::Artist(name) => {
        let open = Message::Ui(UiMessage::RowCommand(
          list,
          index,
          TrackCommand::OpenArtist(name.clone()),
        ));
        let label = i18n.name(&name).to_string();
        wrap = wrap.push(
          mouse_area(row_line(label, size, fonts::UI, roles.variant))
            .interaction(mouse::Interaction::Pointer)
            .on_press(open),
        );
      }
    }
  }
  wrap.clip(true).into()
}

/// Color of the veil that renders the opacity of a group (`m3FadeUp`): that of `base` on the solid page background, none on a background image
/// or a glow (iced has no group opacity, see `widgets::view_transition`).
pub fn fade_veil(app: &App, base: Color) -> Option<Color> {
  // The starting choice no longer holds if a glow appears during the fade: the veil is never painted over it.
  (app
    .entry_motion
    .plain
    .unwrap_or_else(|| app.entry_plain(app.screen))
    && app.hero_url().is_none())
  .then_some(base)
}

/// Track row (`createTrackRow`, `styles.css:1577-1780`): number, thumbnail, title and artist,
/// duration, then the favorite button that only appears on hover. On the artist page, `#view-artist` changes the
/// measures (`styles.css:2034-2082`), removes the number and replaces the favorite with the "..." button, always visible.
pub fn track_row(app: &App, list: ListId, index: usize) -> Element<'_, Message> {
  let in_artist = matches!(list, ListId::Artist | ListId::ArtistVideos);
  let pitch = if in_artist {
    artist::ROW_PITCH
  } else if list == ListId::Album {
    tokens::album_detail::ROW_HEIGHT + metrics::LIST_GAP
  } else {
    ROW_HEIGHT
  };
  let Some(track) = app.list_track(list, index) else {
    return space().height(pitch).into();
  };
  let roles = Roles::of(app);
  // A local file the last reading did not find: its text and cover fade.
  let absent = !app.ui.local_missing.is_empty()
    && local_file_path(track).is_some_and(|path| app.ui.local_missing.contains(path));
  let ink = if absent { roles.faded() } else { roles };
  let platform = &app.data.platform;
  let current = app
    .player
    .current
    .as_ref()
    .is_some_and(|playing| playing.is_same(track, platform));
  let selected = !app.ui.selection.is_empty()
    && app.ui.selection_list == Some(list)
    && app.ui.selection.contains(&track.canonical_id(platform));
  let drop_target = app.ui.press.is_some_and(|press| {
    press.list == list && press.over == index && press.from != index && list.can_reorder()
  }) && !app.open_list_is_smart(list);
  let hovered = app.ui.row_hover == Some((list, index));
  // `background-color 140ms ease`: without track (state set without message, bench), the hover is 0 or 1.
  let hover_mix = app
    .ui
    .row_fade
    .value((list, index), app.now, if hovered { 1.0 } else { 0.0 });
  let ui = |message: UiMessage| Message::Ui(message);
  let command = |command: TrackCommand| ui(UiMessage::RowCommand(list, index, command));

  // Row measures: those of `.track-row`, or of `#view-artist .track-row` (`styles.css:2034-2068`).
  let (title_size, artist_size, duration_size, thumb, thumb_radius, pad_x, pad_y, gap, height) =
    if in_artist {
      (
        artist::TITLE_TEXT_ROW,
        artist::ARTIST_TEXT_ROW,
        artist::DURATION_TEXT_ROW,
        artist::THUMB,
        artist::THUMB_RADIUS,
        artist::ROW_PADDING_X,
        artist::ROW_PADDING_Y,
        artist::ROW_GAP,
        artist::ROW_HEIGHT,
      )
    } else {
      (
        metrics::TITLE_TEXT,
        metrics::ARTIST_TEXT,
        metrics::DURATION_TEXT,
        metrics::THUMB,
        metrics::THUMB_RADIUS,
        metrics::PADDING_X,
        metrics::PADDING_Y,
        metrics::GAP,
        if list == ListId::Album {
          tokens::album_detail::ROW_HEIGHT
        } else {
          metrics::HEIGHT
        },
      )
    };
  let number: Element<'_, Message> = if current {
    playing_bars(ink, app.bar_heights())
  } else {
    row_line(
      row_number(list, track, index).to_string(),
      metrics::NUM_TEXT,
      fonts::UI,
      ink.outline,
    )
  };
  let number = container(number)
    .width(metrics::NUM_WIDTH)
    .align_x(Horizontal::Center);
  let title_color = if current { ink.primary } else { ink.on_surface };
  // `.track-row-title`: `text-overflow: ellipsis` (`styles.css:1681`) on the column width.
  let title_text = app.i18n.name(track.title_text()).to_string();
  let title_height = title_size * tokens::home::H2_LINE;
  let title = responsive(move |size| {
    row_line(
      ellipsize(&title_text, title_size, fonts::MEDIUM, size.width),
      title_size,
      fonts::MEDIUM,
      title_color,
    )
  })
  .width(Fill)
  .height(title_height);
  let explicit = track.is_explicit() && app.settings.show_explicit;
  let is_video = list == ListId::Search
    && track
      .id
      .as_ref()
      .is_some_and(|id| app.ui.search.page().videos.contains(id));
  let what = is_video.then(|| app.i18n.t("Video"));
  let info = column![
    title,
    row_artist(
      &app.i18n,
      ink,
      track,
      explicit,
      what,
      list,
      index,
      artist_size
    )
  ]
  .spacing(metrics::INFO_GAP)
  .width(Fill)
  .clip(true);
  // A search result, a song of an artist or a local file may come without its duration: an empty cell, not "0:00".
  let seconds = track.duration.unwrap_or(0.0);
  let may_lack_duration =
    matches!(list, ListId::Search | ListId::Local) || in_artist || local_file_path(track).is_some();
  let duration = row_line(
    if may_lack_duration && seconds <= 0.0 {
      String::new()
    } else {
      format_duration(seconds)
    },
    duration_size,
    fonts::UI,
    if in_artist { ink.variant } else { ink.outline },
  );
  let favorite = app.data.is_favorite(track);
  // `.track-row-actions`: `opacity: 0` except on hover, the space stays reserved. Artist page: `opacity: 1`
  // and only `.btn-row-more` stays displayed (`styles.css:2069-2081`, `app.js:11375`).
  let actions = if in_artist {
    Row::new().push(tip(
      row_icon_pill(
        roles,
        icons::MORE,
        metrics::ACTION_ICON,
        metrics::ACTION,
        command(TrackCommand::Download),
      ),
      app.i18n.t(tips::DOWNLOAD),
    ))
  } else {
    Row::with_children(
      row_actions(list, track)
        .into_iter()
        .filter(|action| shown_in_row(*action))
        .map(|action| -> Element<'_, Message> {
          if !hovered {
            return space()
              .width(metrics::ACTION)
              .height(metrics::ACTION)
              .into();
          }
          let glyph = match action {
            RowAction::Favorite if favorite => icons::FAVORITE_FILLED,
            RowAction::Favorite => icons::FAVORITE,
            _ => icons::REMOVE,
          };
          tip(
            row_icon_pill(
              roles,
              glyph,
              metrics::ACTION_ICON,
              metrics::ACTION,
              command(action.command()),
            ),
            app.i18n.t(row_action_key(action, favorite)),
          )
        }),
    )
  };
  let mut line = Row::new().spacing(gap).align_y(Vertical::Center);
  if !in_artist {
    line = line.push(number);
  }
  if list != ListId::Album {
    line = line.push(row_thumb(
      app,
      ink,
      app.cover_of(track).as_deref(),
      thumb,
      thumb_radius,
      if absent { FADED_COVER } else { 1.0 },
    ));
  }
  line = line.push(info);
  if list == ListId::Listening
    && let Some(plays) = app.ui.listening.track_plays.get(index)
  {
    line = line.push(row_line(
      super::listening::plays_label(app, *plays),
      duration_size,
      fonts::UI,
      ink.outline,
    ));
  }
  if let Some(mark) = app.offline_mark(list, track) {
    line = line.push(super::offline::row_mark(app, ink, mark));
  }
  line = line.push(duration).push(actions);
  // `#album-tracks-list .track-row` : toujours 20 px, survol `surface-container-high` (`styles.css:8650-8655`).
  let in_album = list == ListId::Album;
  let radius = if in_album {
    tokens::album_detail::ROW_RADIUS
  } else {
    metrics::RADIUS
  };
  let background = if selected {
    Some(blend(roles.primary, roles.high, metrics::SELECTED_SHARE))
  } else if current {
    Some(roles.high)
  } else if hover_mix > 0.0 {
    // `transparent` toward the color: premultiplied interpolation, the hue stays, only the opacity rises.
    let target = if in_album {
      roles.high
    } else {
      roles.container
    };
    Some(Color {
      a: target.a * hover_mix,
      ..target
    })
  } else {
    None
  };
  let body = container(line)
    .padding(iced::Padding {
      top: pad_y,
      right: pad_x,
      bottom: pad_y,
      left: pad_x,
    })
    .height(height)
    .width(Fill)
    .style(move |_| container::Style {
      background: background.map(Background::Color),
      border: if drop_target {
        Border {
          color: roles.primary,
          width: 2.0,
          radius: radius.into(),
        }
      } else {
        border::rounded(radius)
      },
      ..container::Style::default()
    });
  let area = mouse_area(body)
    .on_press(ui(UiMessage::RowPressed(list, index)))
    .on_enter(ui(UiMessage::RowEntered(list, index)))
    .on_exit(ui(UiMessage::RowLeft(list, index)))
    .on_release(ui(UiMessage::RowReleased));
  let entry = focusable(area)
    .on_activate(Some(ui(UiMessage::RowActivated(list, index))))
    .on_context(move |position| Message::Ui(UiMessage::RowMenu(list, index, position)))
    .ripple_key(ControlKey::new((list, index)), roles.on_surface, radius)
    .radius(radius)
    .list_row(
      RowMark { list, index },
      crate::list_keys::cursor(app, list, index),
    );
  // `m3FadeUp` of `.track-row`: opacity only (see `tokens::fade_up::ROW_OFFSET`), rank = the row's `:nth-child`.
  let entry: Element<'_, Message> = view_transition(
    entry,
    app.entry_motion.row_pose(index, app.now),
    fade_veil(app, roles.page),
  )
  .into();
  column![entry, space().height(metrics::LIST_GAP)]
    .height(pitch)
    .into()
}

/// Virtualized track list.
pub fn track_list(app: &App, list: ListId) -> Element<'_, Message> {
  app.ui.list(list).view(
    list.scroll_id(),
    app.list_len(list),
    move |viewport| {
      Message::Ui(UiMessage::ListScrolled(
        list,
        viewport.absolute_offset().y,
        viewport.bounds().height,
      ))
    },
    move |index| track_row(app, list, index),
  )
}

/// Selection bar (`updateBulkSelectBar`).
pub fn selection_bar(app: &App) -> Option<Element<'_, Message>> {
  if app.ui.selection.is_empty() {
    return None;
  }
  let ui = |message: UiMessage| Some(Message::Ui(message));
  let mut bar = row![
    text(
      app
        .i18n
        .count(app.ui.selection.len(), "1 selected", "{count} selected")
    )
    .size(13)
    .width(Fill),
    crate::widgets::button::text_button(app.i18n.t("Select all"), ui(UiMessage::SelectAll)),
    crate::widgets::button::text_button(
      app.i18n.t("Add to playlist"),
      ui(UiMessage::SelectionToPlaylist)
    ),
    crate::widgets::button::text_button(
      app.i18n.t("Add to favorites"),
      ui(UiMessage::SelectionToFavorites)
    ),
  ]
  .spacing(8)
  .align_y(iced::alignment::Vertical::Center);
  let removable = |list: ListId| {
    matches!(list, ListId::Local | ListId::Playlist) && !app.open_list_is_smart(list)
  };
  if app.ui.selection_list.is_some_and(removable) {
    bar = bar.push(crate::widgets::button::text_button(
      app.i18n.t("Remove"),
      ui(UiMessage::SelectionRemove),
    ));
  }
  bar = bar.push(crate::widgets::button::text_button(
    app.i18n.t("Cancel"),
    ui(UiMessage::ClearSelection),
  ));
  Some(
    container(bar)
      .padding([6, 16])
      .width(Fill)
      .style(|theme: &Theme| {
        container::Style::default().background(theme.extended_palette().background.weak.color)
      })
      .into(),
  )
}

/// `.main-content`: page that scrolls as one block, with the padding of the central panel. The bar
/// 5 px only takes its place if the page overflows (measured: right edge at 1572 px on `04e`, 1568 px on `03`).
pub(super) fn main_page<'a>(
  roles: Roles,
  content: Element<'a, Message>,
  id: &'static str,
  overflow: bool,
) -> scrollable::Scrollable<'a, Message> {
  use tokens::home as page;
  let right = page::MAIN_RIGHT + if overflow { page::SCROLLBAR } else { 0.0 };
  scrollable(container(content).padding(iced::Padding {
    top: page::MAIN_TOP,
    right,
    bottom: page::MAIN_BOTTOM,
    left: page::MAIN_LEFT,
  }))
  .id(id)
  .direction(scrollable::Direction::Vertical(
    scrollable::Scrollbar::new()
      .width(page::SCROLLBAR)
      .scroller_width(page::SCROLLBAR)
      .margin(0),
  ))
  .style(move |_, status| super::home::page_scroll_style(roles, status))
  .width(Fill)
  .height(Fill)
}

/// A page starting at its top at each new `run`. In iced 0.14 a keyed column of one child keeps its states across a
/// change of key: two wrappers take turns.
pub(super) fn keyed_by_run(run: u64, page: Element<'_, Message>) -> Element<'_, Message> {
  if run.is_multiple_of(2) {
    column![page].width(Fill).height(Fill).into()
  } else {
    keyed_column([(run, page)]).width(Fill).height(Fill).into()
  }
}

/// Column of simple rows for the sidebar.
pub fn plain_column<'a>(items: Vec<Element<'a, Message>>) -> Element<'a, Message> {
  Column::from_vec(items).spacing(2).width(Fill).into()
}

#[cfg(test)]
mod tests {
  use super::*;
  use RowAction::*;

  #[test]
  fn a_narrow_list_header_loses_radio_then_shuffle() {
    let app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      crate::i18n::I18n::default(),
    );
    let gap = 8.0;
    let (shuffle, radio) = (
      action_width(&app, "Shuffle", false) + gap,
      action_width(&app, "Radio", false) + gap,
    );
    let kept = kept_actions_width(&app, gap) + 200.0;
    let fit = |free: f32| list_actions_fit(&app, kept + free, gap, 200.0);
    assert_eq!(fit(shuffle + radio + 1.0), (true, true));
    assert_eq!(fit(shuffle + radio - 1.0), (true, false));
    assert_eq!(fit(shuffle - 1.0), (false, false));
    assert_eq!(fit(-500.0), (false, false));
  }

  fn remote() -> Track {
    Track {
      platform: Some("ytmusic".to_string()),
      ..Track::default()
    }
  }

  fn local() -> Track {
    Track {
      platform: Some("local".to_string()),
      ..Track::default()
    }
  }

  #[test]
  fn a_remote_row_ends_with_the_download_button() {
    assert_eq!(
      row_actions(ListId::Search, &remote()),
      [Share, Favorite, Art, AddToPlaylist, Download]
    );
  }

  #[test]
  fn a_local_row_removes_the_file_and_has_no_download_button() {
    for list in [ListId::Local, ListId::Favorites] {
      let actions = row_actions(list, &local());
      assert_eq!(actions, [Share, Favorite, Art, AddToPlaylist, RemoveLocal]);
    }
    assert!(!row_actions(ListId::Local, &remote()).contains(&Download));
  }

  #[test]
  fn a_playlist_row_ends_with_its_own_removal() {
    assert_eq!(
      row_actions(ListId::Playlist, &remote()),
      [
        Share,
        Favorite,
        Art,
        AddToPlaylist,
        Download,
        RemoveFromPlaylist
      ]
    );
    assert_eq!(
      row_actions(ListId::Playlist, &local()),
      [
        Share,
        Favorite,
        Art,
        AddToPlaylist,
        RemoveLocal,
        RemoveFromPlaylist
      ]
    );
  }

  #[test]
  fn each_row_button_sends_its_command() {
    assert_eq!(Share.command(), TrackCommand::Share);
    assert_eq!(Art.command(), TrackCommand::Art);
    assert_eq!(Download.command(), TrackCommand::Download);
    assert_eq!(RemoveLocal.command(), TrackCommand::RemoveLocal);
  }

  #[test]
  fn only_the_favorite_button_stays_on_a_row() {
    for action in [
      Share,
      Art,
      AddToPlaylist,
      Download,
      RemoveLocal,
      RemoveFromPlaylist,
    ] {
      assert!(!shown_in_row(action), "{action:?}");
    }
    assert!(shown_in_row(Favorite));
  }

  #[test]
  fn a_row_is_numbered_from_one_and_an_album_row_by_its_track_number() {
    let mut track = remote();
    assert_eq!(row_number(ListId::Search, &track, 0), 1);
    assert_eq!(row_number(ListId::Album, &track, 4), 5);
    track.extra.insert("no".to_string(), 9.into());
    assert_eq!(row_number(ListId::Album, &track, 4), 9);
    assert_eq!(row_number(ListId::Search, &track, 4), 5);
  }
}
