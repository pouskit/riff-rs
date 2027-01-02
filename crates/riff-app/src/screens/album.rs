//! "Album detail" view `#view-album` of Riff 44.1.1:
//! background `#album-hero-fx` (blurred cover), round back button, then the grid
//! `.album-layout` with the `.album-side` column (cover, title, clickable artist, details, save button or
//! rating dot of a mix) and the track list. Only the list scrolls: the button and the column stay in place. In a narrow
//! page, the column becomes a card above the list, which scrolls with it under the button. Also serves the daily mix.
//! See [`tokens::album_detail`].

use super::chrome::{tip, tips};
use super::common::{keyed_by_run, list_actions_fit, list_actions_shown, page_beside, track_row};
use super::home::{Roles, g_spinner, icon_pill, loaded};
use super::right_panel::ellipsize;
use crate::app::{App, Message};
use crate::i18n::I18n;
use crate::images::{ImageKey, SIZE_HERO};
use crate::library::{ArtistToken, split_artist_tokens};
use crate::theme::tokens::album_detail as metrics;
use crate::theme::tokens::home as page;
use crate::theme::{fonts, icons};
use crate::ui::{AlbumView, ListId, ListRef, UiMessage};
use crate::ui_ids::named;
use crate::user_data::{AlbumKind, SavedAlbum};
use crate::widgets::button::outline;
use crate::widgets::focus::focusable;
use iced::alignment::{Horizontal, Vertical};
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::LineHeight;
use iced::widget::{
  Container, Row, button, column, container, image, mouse_area, responsive, row, scrollable, space,
  text,
};
use iced::{Background, Color, ContentFit, Element, Fill, Padding, border, mouse};

pub(crate) const PAGE_ID: &str = "view-album";
/// Name that Riff does not make clickable.
const UNKNOWN_ARTIST: &str = "unknown artist";

/// Details line `#album-detail-count`: type, year, track count.
fn meta_line(i18n: &I18n, album: &SavedAlbum, count: usize) -> String {
  [
    Some(i18n.t(match album.list_kind() {
      // Of the day or of the moment.
      AlbumKind::Mix => "Mix",
      _ => album.kind.as_deref().unwrap_or("Album"),
    })),
    album.year.clone().filter(|year| !year.is_empty()),
    (count > 0).then(|| i18n.count(count, "1 track", "{count} tracks")),
  ]
  .into_iter()
  .flatten()
  .collect::<Vec<_>>()
  .join(" · ")
}

/// An artist name opens its page, except "Unknown artist".
fn is_openable(name: &str) -> bool {
  !name.is_empty() && name.to_lowercase() != UNKNOWN_ARTIST
}

/// Opened by a link, and its name has not come, or never will.
fn is_nameless(view: &AlbumView) -> bool {
  view.album.title.is_none() && (view.loading || view.error.is_some())
}

/// The artist line, blank while a list opened by its id waits for its author, and for a shared list, which has none.
fn artists_of<'a>(i18n: &I18n, view: &AlbumView, roles: Roles) -> Element<'a, Message> {
  if is_nameless(view) || view.shared.is_some() {
    return space().into();
  }
  artist_line(
    i18n,
    roles,
    view.album.artist.as_deref().unwrap_or(""),
    view.is_mix(),
  )
}

/// `#album-detail-artist`: one `.artist-link-part` link per artist (`renderClickableArtists`), separators at 75 %
/// opacity (`.artist-sep`), all in weight 600 and color `primary`. A mix has only plain text.
fn artist_line<'a>(i18n: &I18n, roles: Roles, raw: &str, mix: bool) -> Element<'a, Message> {
  let size = metrics::ARTIST_TEXT;
  let line = |label: String, color: Color| {
    text(label)
      .size(size)
      .font(fonts::SEMIBOLD)
      .color(color)
      .wrapping(text::Wrapping::None)
  };
  if mix {
    return text(raw.to_string())
      .size(size)
      .font(fonts::SEMIBOLD)
      .color(roles.primary)
      .into();
  }
  let parts = split_artist_tokens(raw)
    .into_iter()
    .map(|token| -> Element<'a, Message> {
      match token {
        ArtistToken::Sep(separator) => line(
          separator,
          Color {
            a: 0.75,
            ..roles.variant
          },
        )
        .into(),
        ArtistToken::Artist(name) => {
          let label = line(i18n.name(&name).to_string(), roles.primary);
          if is_openable(&name) {
            mouse_area(label)
              .interaction(mouse::Interaction::Pointer)
              .on_press(Message::Ui(UiMessage::OpenArtist(name)))
              .into()
          } else {
            label.into()
          }
        }
      }
    });
  row(parts).wrap().into()
}

/// `#album-detail-cover`: square image with 20 px corners, 2 x 2 mosaic for a mix, or flat `surface-container`.
fn cover<'a>(app: &App, roles: Roles, side: f32) -> Element<'a, Message> {
  let view = &app.ui.album;
  let radius = border::Radius::from(metrics::COVER_RADIUS);
  let flat = move |content: Option<Element<'a, Message>>| -> Element<'a, Message> {
    let mut frame = container(content.unwrap_or_else(|| space().into()))
      .width(side)
      .height(side)
      .style(move |_| {
        container::Style::default()
          .background(roles.container)
          .border(border::Border::default().rounded(radius))
      });
    frame = frame.clip(true);
    frame.into()
  };
  if view.grid_covers.len() >= 4 {
    let gap = metrics::COVER_GRID_GAP;
    let cell = (side - 3.0 * gap) / 2.0;
    let small = border::Radius::from(metrics::COVER_GRID_RADIUS);
    let at = |index: usize| -> Element<'a, Message> {
      view
        .grid_covers
        .get(index)
        .and_then(|url| loaded(app, url, cell, cell, small))
        .unwrap_or_else(|| space().width(cell).height(cell).into())
    };
    let grid = column![
      row![at(0), at(1)].spacing(gap),
      row![at(2), at(3)].spacing(gap)
    ]
    .spacing(gap);
    return container(grid)
      .padding(gap)
      .width(side)
      .height(side)
      .style(move |_| {
        container::Style::default()
          .background(roles.container)
          .border(border::Border::default().rounded(radius))
      })
      .into();
  }
  let handle = view
    .album
    .cover
    .as_deref()
    .and_then(|url| app.images.get(&ImageKey::new(url, SIZE_HERO)));
  match handle {
    Some(handle) => image(handle.clone())
      .width(side)
      .height(side)
      .content_fit(ContentFit::Cover)
      .border_radius(radius)
      .into(),
    None => flat(None),
  }
}

/// Round button of a mix's rating dot (`.daily-mix-rate-btn`): `surface-container-high`, `highest` on hover.
fn rate_button<'a>(roles: Roles, glyph: &'a str, message: Message) -> Element<'a, Message> {
  let side = metrics::MIX_BUTTON;
  let widget = button(container(icons::glyph_px(glyph, metrics::MIX_ICON)).center(Fill))
    .padding(0)
    .width(side)
    .height(side)
    .style(move |theme, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      let style = button::Style {
        background: Some(Background::Color(if hovered {
          roles.highest
        } else {
          roles.high
        })),
        text_color: if hovered {
          roles.on_surface
        } else {
          roles.variant
        },
        border: outline(theme, status, side / 2.0),
        ..button::Style::default()
      };
      roles.secondary(style, status)
    })
    .on_press(message.clone());
  focusable(widget)
    .on_activate(Some(message))
    .radius(side / 2.0)
    .into()
}

/// The two thumbs that rate a mix.
fn thumbs<'a>(app: &App, roles: Roles) -> [Element<'a, Message>; 2] {
  [
    (icons::MIX_LIKE, true, "Like"),
    (icons::MIX_DISLIKE, false, "Dislike"),
  ]
  .map(|(glyph, liked, label)| {
    tip(
      rate_button(roles, glyph, Message::Ui(UiMessage::RateMix(liked))),
      app.i18n.t(label),
    )
  })
}

/// `.daily-mix-feedback`: "Do you like these tracks?" and the two thumbs, as long as the mix has no rating.
fn mix_feedback<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let label = text(app.i18n.t("Do you like these tracks?"))
    .size(metrics::MIX_LABEL_TEXT)
    .font(fonts::MEDIUM)
    .color(roles.variant)
    .wrapping(text::Wrapping::None);
  let buttons = row(thumbs(app, roles)).spacing(metrics::MIX_BUTTONS_GAP);
  let pill = container(
    row![label, buttons]
      .spacing(metrics::MIX_GAP)
      .align_y(Vertical::Center),
  )
  .padding([metrics::MIX_PADDING_Y, metrics::MIX_PADDING_X])
  .style(move |_| {
    container::Style::default()
      .background(roles.container)
      .border(border::rounded(9999))
  });
  column![space().height(metrics::MIX_MARGIN_TOP), pill].into()
}

/// Empty while a list opened by its id waits for its name, and if it never comes.
fn title_of(view: &AlbumView) -> String {
  view.album.title.clone().unwrap_or_else(|| {
    if is_nameless(view) {
      String::new()
    } else {
      "Untitled album".to_string()
    }
  })
}

/// Type, year and track count of the open album.
fn meta<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  let view = &app.ui.album;
  let count = if view.tracks.is_empty() {
    view.album.track_count.unwrap_or(0.0) as usize
  } else {
    view.tracks.len()
  };
  text(meta_line(&app.i18n, &view.album, count))
    .size(metrics::META_TEXT)
    .color(roles.variant)
    .line_height(LineHeight::Relative(metrics::META_LINE))
    .into()
}

/// "Play", "Shuffle", "Radio" and "...", those of `shown` among the second and third.
fn actions<'a>(app: &'a App, roles: Roles, shown: (bool, bool)) -> Row<'a, Message> {
  let view = &app.ui.album;
  let ready = !view.loading && !view.tracks.is_empty();
  // A link that failed has nothing to offer, not even a menu.
  if view.error.is_some() && app.is_empty_link(&view.album) {
    return Row::new();
  }
  list_actions_shown(
    app,
    roles,
    ListRef::Album(Box::new(view.album.clone())),
    ready,
    Vec::new(),
    shown,
  )
  .spacing(metrics::ACTIONS_GAP)
}

/// The save button, absent for a mix and with the "Albums" view hidden.
fn save<'a>(app: &'a App, roles: Roles) -> Option<Element<'a, Message>> {
  let view = &app.ui.album;
  let shared = view.shared.is_some();
  // A link without tracks has nothing to keep.
  let empty_link =
    view.tracks.is_empty() && (view.album.title.is_none() || view.album.is_linked() || shared);
  if view.is_mix() || empty_link {
    return None;
  }
  // A shared list is kept as a new playlist each time: its heart is never filled.
  let saved = !shared && app.data.is_album_saved(&view.album);
  let glyph = if saved {
    icons::FAVORITE_FILLED
  } else {
    icons::FAVORITE
  };
  Some(tip(
    named(
      "album-save",
      icon_pill(
        roles,
        glyph,
        metrics::SAVE_ICON,
        metrics::SAVE_SIZE,
        Message::Ui(UiMessage::ToggleSaveAlbum),
      ),
    ),
    app.i18n.t(if shared {
      "Save playlist"
    } else {
      tips::save_album(saved)
    }),
  ))
}

/// The open mix has no rating yet.
fn unrated_mix(app: &App) -> bool {
  let view = &app.ui.album;
  view.is_mix()
    && view
      .album
      .id
      .as_deref()
      .is_some_and(|id| app.data.mix_rating(id).is_none())
}

/// `.album-side`: `surface-container` background at 72 % over the blurred background, 24 px corners.
fn panel<'a>(roles: Roles, body: impl Into<Element<'a, Message>>) -> Container<'a, Message> {
  container(body)
    .padding(metrics::SIDE_PADDING)
    .style(move |_| {
      container::Style::default()
        .background(Color {
          a: metrics::SIDE_SHARE,
          ..roles.container
        })
        .border(border::rounded(metrics::SIDE_RADIUS))
    })
}

/// The card above the list of a narrow page: small cover on the left, texts and buttons on the right. Its height is
/// fixed, for [`list_top`].
fn narrow_card<'a>(
  app: &'a App,
  roles: Roles,
  window_width: f32,
  page_width: f32,
) -> Element<'a, Message> {
  let view = &app.ui.album;
  let inner = page_width
    - page::MAIN_LEFT
    - page::MAIN_RIGHT
    - page::SCROLLBAR
    - 2.0 * (metrics::LAYOUT_PADDING_X + metrics::SIDE_PADDING);
  let cover_side = (inner * metrics::NARROW_COVER_SHARE)
    .clamp(metrics::NARROW_COVER_MIN, metrics::NARROW_COVER_MAX);
  let room = inner - cover_side - metrics::SIDE_GAP;
  let title_size = metrics::title_size(window_width);
  let name = app.i18n.name(&title_of(view)).to_string();
  let color = roles.on_surface;
  let title = responsive(move |size| {
    text(ellipsize(&name, title_size, fonts::BOLD, size.width))
      .size(title_size)
      .font(fonts::BOLD)
      .color(color)
      .line_height(LineHeight::Relative(metrics::TITLE_LINE))
      .wrapping(text::Wrapping::None)
      .into()
  })
  .width(Fill)
  .height(title_size * metrics::TITLE_LINE);
  // One line: the other artists of a long list are cut.
  let artists = container(artists_of(&app.i18n, view, roles))
    .height(metrics::ARTIST_TEXT * page::H2_LINE)
    .width(Fill)
    .clip(true);
  // The save button, or the thumbs of a mix without their question: on the line of the buttons.
  let save = save(app, roles);
  let rates = unrated_mix(app).then(|| thumbs(app, roles));
  let beside = save
    .as_ref()
    .map_or(0.0, |_| metrics::SAVE_SIZE + metrics::ACTIONS_GAP)
    + rates
      .as_ref()
      .map_or(0.0, |_| 2.0 * (metrics::MIX_BUTTON + metrics::ACTIONS_GAP));
  let shown = list_actions_fit(app, room, metrics::ACTIONS_GAP, beside);
  let buttons = actions(app, roles, shown)
    .push(save)
    .extend(rates.into_iter().flatten())
    .align_y(Vertical::Center);
  let info = column![title, artists, meta(app, roles), buttons]
    .spacing(metrics::NARROW_TEXT_GAP)
    .width(Fill);
  panel(
    roles,
    row![cover(app, roles, cover_side), info].spacing(metrics::SIDE_GAP),
  )
  .width(Fill)
  .height(metrics::NARROW_CARD)
  .clip(true)
  .into()
}

fn side<'a>(
  app: &'a App,
  roles: Roles,
  window_width: f32,
  cover_side: f32,
) -> Element<'a, Message> {
  let view = &app.ui.album;
  let title = text(app.i18n.name(&title_of(view)).to_string())
    .size(metrics::title_size(window_width))
    .font(fonts::BOLD)
    .color(roles.on_surface)
    .line_height(LineHeight::Relative(metrics::TITLE_LINE))
    .width(Fill);
  let body = column![
    container(cover(app, roles, cover_side)).center_x(Fill),
    title,
    artists_of(&app.i18n, view, roles),
    meta(app, roles),
    actions(app, roles, (true, true))
      .push(save(app, roles))
      .wrap(),
  ]
  .push(unrated_mix(app).then(|| mix_feedback(app, roles)))
  .spacing(metrics::SIDE_GAP)
  .width(Fill);
  panel(roles, body).width(metrics::SIDE_WIDTH).into()
}

/// Track list, or the loading indicator, or the error message (`.empty-hint` in `error` color).
fn tracks<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  let view = &app.ui.album;
  if view.loading {
    return container(g_spinner(
      metrics::LOADER_SIZE,
      roles,
      app.now.saturating_duration_since(app.epoch),
    ))
    .padding([metrics::LOADER_PADDING_Y, 0.0])
    .width(Fill)
    .align_x(Horizontal::Center)
    .into();
  }
  if let Some(error) = &view.error {
    let scheme = app.theme.scheme.error;
    let color = Color::from_rgb8(scheme.red, scheme.green, scheme.blue);
    let reason = app.i18n.t(error);
    // What became of a link is said as it is.
    let message = if view.album.is_linked() || view.shared.is_some() {
      reason
    } else {
      app
        .i18n
        .t("Failed to load album: {error}")
        .replace("{error}", &reason)
    };
    return container(text(message).size(metrics::HINT_TEXT).color(color))
      .padding([metrics::HINT_PADDING_Y, 0.0])
      .width(Fill)
      .align_x(Horizontal::Center)
      .into();
  }
  let rows = app
    .ui
    .list(ListId::Album)
    .window(app.list_len(ListId::Album), move |index| {
      track_row(app, ListId::Album, index)
    });
  let more = view.loading_more.then(|| {
    text(app.i18n.t("Loading more tracks"))
      .size(metrics::HINT_TEXT)
      .color(roles.outline)
      .width(Fill)
      .height(metrics::MORE_HEIGHT)
      .align_x(Horizontal::Center)
      .align_y(Vertical::Center)
  });
  let rows = crate::list_keys::keyed(app, ListId::Album, rows);
  column![rows].push(more).width(Fill).into()
}

/// Height of the back button and of what is around it.
const BACK_ROOM: f32 = page::MAIN_TOP + metrics::BACK_SIZE + metrics::BACK_MARGIN;

/// Offset of the list in the scrolling page: level with the column, or under the card of a narrow page, whose back button
/// does not scroll.
#[must_use]
pub fn list_top(narrow: bool) -> f32 {
  let above = if narrow {
    metrics::NARROW_CARD + metrics::NARROW_GAP
  } else {
    BACK_ROOM
  };
  metrics::LAYOUT_PADDING_TOP + above
}

/// Width of the side column inside its padding.
const SIDE_INNER: f32 = metrics::SIDE_WIDTH - 2.0 * metrics::SIDE_PADDING;

/// Side of the cover: the column width, less in a low page so that the list buttons under it stay in view.
fn cover_side(page_height: f32) -> f32 {
  (page_height - metrics::COVER_ROOM).clamp(metrics::COVER_MIN, SIDE_INNER)
}

/// Height of what scrolls, to know whether the scrollbar takes its place.
fn content_height(app: &App, narrow: bool) -> f32 {
  let view = &app.ui.album;
  let more = if view.loading_more {
    metrics::MORE_HEIGHT
  } else {
    0.0
  };
  let list = if view.loading || view.error.is_some() {
    2.0 * metrics::LOADER_PADDING_Y + metrics::LOADER_SIZE
  } else {
    app.list_len(ListId::Album) as f32 * app.ui.row_height(ListId::Album) + more
  };
  list_top(narrow)
    + list
    + metrics::LAYOUT_PADDING_BOTTOM
    + metrics::PAGE_BOTTOM_EXTRA
    + page::MAIN_BOTTOM
}

/// Pixels a line of the wheel scrolls, as in iced's `scrollable`.
const WHEEL_LINE: f32 = 60.0;

#[must_use]
pub fn view<'a>(app: &'a App) -> Element<'a, Message> {
  let roles = Roles::of(app);
  let window_width = app.window.size.unwrap_or(crate::app::DEFAULT_WINDOW).width;
  responsive(move |size| {
    let narrow = size.width < metrics::NARROW_BELOW;
    let back = tip(
      named(
        "album-back",
        icon_pill(
          roles,
          icons::ALBUM_BACK,
          metrics::BACK_ICON,
          metrics::BACK_SIZE,
          Message::Back,
        ),
      ),
      app.i18n.t(tips::BACK),
    );
    let back = container(back).padding(Padding {
      top: page::MAIN_TOP,
      bottom: metrics::BACK_MARGIN,
      left: page::MAIN_LEFT,
      ..Padding::ZERO
    });
    // `body` at the top of what scrolls, `left` from its edge.
    let scrolled = |body: Element<'a, Message>, top: f32, left: f32, height: f32| {
      let layout = container(body).padding(Padding {
        top: metrics::LAYOUT_PADDING_TOP,
        right: metrics::LAYOUT_PADDING_X,
        bottom: metrics::LAYOUT_PADDING_BOTTOM + metrics::PAGE_BOTTOM_EXTRA,
        left: 0.0,
      });
      page_beside(
        roles,
        layout.width(Fill).into(),
        PAGE_ID,
        content_height(app, narrow) > height,
        (top, left),
      )
      .on_scroll(move |viewport| {
        Message::Ui(UiMessage::AlbumScrolled(
          viewport.absolute_offset().y,
          viewport.bounds().height,
          narrow,
        ))
      })
    };
    let inset = page::MAIN_LEFT + metrics::LAYOUT_PADDING_X;
    let page: Element<'a, Message> = if narrow {
      let body = column![
        narrow_card(app, roles, window_width, size.width),
        tracks(app, roles)
      ]
      .spacing(metrics::NARROW_GAP);
      column![
        back,
        scrolled(body.into(), 0.0, inset, size.height - BACK_ROOM)
      ]
      .into()
    } else {
      let panel = side(app, roles, window_width, cover_side(size.height));
      let panel = container(panel).padding(Padding {
        top: metrics::LAYOUT_PADDING_TOP,
        bottom: metrics::LAYOUT_PADDING_BOTTOM,
        left: inset,
        ..Padding::ZERO
      });
      // Taller than a low window, the column scrolls by itself before the list does.
      let fixed = scrollable(column![back, panel])
        .direction(Direction::Vertical(Scrollbar::hidden()))
        .height(Fill);
      let fixed = mouse_area(fixed).on_scroll(|delta| {
        let y = match delta {
          mouse::ScrollDelta::Lines { y, .. } => y * WHEEL_LINE,
          mouse::ScrollDelta::Pixels { y, .. } => y,
        };
        Message::Ui(UiMessage::AlbumWheel(-y))
      });
      row![
        fixed,
        scrolled(
          tracks(app, roles),
          BACK_ROOM,
          metrics::LAYOUT_GAP,
          size.height
        )
      ]
      .into()
    };
    keyed_by_run(app.ui.album.run, page)
  })
  .width(Fill)
  .height(Fill)
  .into()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::theme::tokens;

  fn english() -> I18n {
    I18n::load("en", std::path::Path::new(""))
  }

  fn album(kind: Option<&str>, year: Option<&str>) -> SavedAlbum {
    SavedAlbum {
      kind: kind.map(str::to_string),
      year: year.map(str::to_string),
      ..SavedAlbum::default()
    }
  }

  /// 08: "Album · 2013 · 13 tracks".
  #[test]
  fn the_meta_line_lists_type_year_and_count() {
    assert_eq!(
      meta_line(&english(), &album(None, Some("2013")), 13),
      "Album · 2013 · 13 tracks"
    );
    assert_eq!(
      meta_line(&english(), &album(None, Some("2013")), 1),
      "Album · 2013 · 1 track"
    );
  }

  /// `[type, year, count].filter(Boolean)`: an empty year or no track are omitted.
  #[test]
  fn the_meta_line_skips_what_is_missing() {
    assert_eq!(meta_line(&english(), &album(None, Some("")), 0), "Album");
    assert_eq!(
      meta_line(&english(), &album(Some("Single"), None), 2),
      "Single · 2 tracks"
    );
  }

  /// Page of 891 px in a 1920 x 1080 window, of 531 px in a 1280 x 720 one.
  #[test]
  fn the_cover_shrinks_only_in_a_low_window() {
    assert!((cover_side(891.0) - SIDE_INNER).abs() < 1e-4);
    assert!(cover_side(531.0) < tokens::css(170.0));
    assert!((cover_side(200.0) - metrics::COVER_MIN).abs() < 1e-4);
  }

  #[test]
  fn an_unknown_artist_is_not_a_link() {
    assert!(is_openable("Daft Punk"));
    assert!(!is_openable("Unknown artist"));
    assert!(!is_openable(""));
  }

  /// `clamp(26px, 2.6vw, 36px)`: 36 px CSS at the target viewport (2031 px CSS), 26 px below 1000 px CSS.
  #[test]
  fn the_title_follows_the_viewport_width_between_26_and_36_css_px() {
    assert!((metrics::title_size(1920.0) - tokens::css(36.0)).abs() < 1e-4);
    assert!((metrics::title_size(800.0) - tokens::css(26.0)).abs() < 1e-4);
    let mid = metrics::title_size(1200.0);
    assert!(mid > tokens::css(26.0) && mid < tokens::css(36.0), "{mid}");
  }

  /// 08, 1920 x 1080: the side panel covers 314 to 616 px, the list starts at 658 px.
  #[test]
  fn the_side_and_the_list_sit_where_the_capture_puts_them() {
    let left = 272.0 + page::MAIN_LEFT + metrics::LAYOUT_PADDING_X;
    assert!((left - 314.0).abs() < 1.5, "{left}");
    let list = left + metrics::SIDE_WIDTH + metrics::LAYOUT_GAP;
    assert!((list - 658.0).abs() < 1.5, "{list}");
  }
}
