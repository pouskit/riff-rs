//! Panneau droit `#right-panel` de Riff 44.1.1.
//! The dimensions are in CSS pixels converted by [`tokens::css`];
//! voir [`tokens::right_panel`].
//!
//! The only right column: three tabs and a cross, then the rest of the queue ([`super::queue_panel`]), the cover and
//! the lines of the lyrics, or the Jam ([`super::jam_panel`]). Without a current track, only the last one. The sound
//! settings have their own window ([`super::audio_window`]), and a tab in the expanded player. The commands of the lyrics only appear under the pointer (`.rp-controls-visible`).

use super::chrome::tip;
use super::lyrics::panel_lyrics;
use super::window_frame::overlay;
use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::i18n::I18n;
use crate::images::{ImageKey, SIZE_CARD};
use crate::library::split_artists;
use crate::lyrics::update::LyricsMessage;
use crate::share_card::window::ShareMessage;
use crate::theme::tokens::right_panel as rp;
use crate::theme::{fonts, icons, tokens};
use crate::ui::{SidePanel, UiMessage};
use crate::ui_ids::named;
use crate::user_data::Track;
use crate::widgets::button::glass_at;
use crate::widgets::focus::focusable;
use iced::advanced::graphics::text::Paragraph;
use iced::advanced::text::{self as advanced_text, Paragraph as _};
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::{LineHeight, Shaping};
use iced::widget::{
  Column, Row, button, column, container, image, mouse_area, row, space, stack, text,
};
use iced::{
  Background, Border, Color, ContentFit, Element, Fill, Font, Length, Padding, Pixels, Shadow,
  Size, Theme, Vector, border, mouse,
};
use material_colors::color::Rgb;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;

/// Riff color roles used by the panel (`--md-sys-color-*`).
#[derive(Clone, Copy)]
struct Roles {
  on_surface: Color,
  on_primary: Color,
  variant: Color,
  outline: Color,
  container: Color,
  high: Color,
  highest: Color,
  primary: Color,
  /// `--page-bg`.
  page: Color,
  /// [`App::glass_buttons`].
  glass: bool,
}

fn rgb(color: Rgb) -> Color {
  Color::from_rgb8(color.red, color.green, color.blue)
}

impl Roles {
  fn of(app: &App) -> Self {
    let s = &app.theme.scheme;
    Self {
      on_surface: rgb(s.on_surface),
      on_primary: rgb(s.on_primary),
      variant: rgb(s.on_surface_variant),
      outline: rgb(s.outline),
      container: rgb(s.surface_container),
      high: rgb(s.surface_container_high),
      highest: rgb(s.surface_container_highest),
      primary: rgb(s.primary),
      page: rgb(s.surface_dim),
      glass: app.glass_buttons(),
    }
  }

  fn secondary(self, style: button::Style, status: button::Status) -> button::Style {
    if self.glass {
      glass_at(style, self.on_surface, status)
    } else {
      style
    }
  }
}

fn with_alpha(color: Color, alpha: f32) -> Color {
  Color {
    a: color.a * alpha,
    ..color
  }
}

/// Panel background: `color-mix(in srgb, var(--page-bg) 98%, white 2%)`.
#[must_use]
pub(super) fn background(app: &App) -> Color {
  let page = Roles::of(app).page;
  let mix = |channel: f32| channel * (1.0 - rp::WHITE_SHARE) + rp::WHITE_SHARE;
  Color::from_rgb(mix(page.r), mix(page.g), mix(page.b))
}

/// Two-generation memo: `current` fills up to `capacity`, then becomes `previous` and a fresh `current` starts.
/// A hit in `previous` is promoted, so entries in use survive rotations and the whole stays under `2 * capacity`.
struct Generations<K, V> {
  current: HashMap<K, V>,
  previous: HashMap<K, V>,
  capacity: usize,
}

impl<K: Eq + Hash, V: Clone> Generations<K, V> {
  fn new(capacity: usize) -> Self {
    Self {
      current: HashMap::new(),
      previous: HashMap::new(),
      capacity,
    }
  }

  fn get(&mut self, key: &K) -> Option<V> {
    if let Some(hit) = self.current.get(key) {
      return Some(hit.clone());
    }
    let (key, value) = self.previous.remove_entry(key)?;
    self.insert(key, value.clone());
    Some(value)
  }

  fn insert(&mut self, key: K, value: V) {
    if self.current.len() >= self.capacity && !self.current.contains_key(&key) {
      self.previous = std::mem::take(&mut self.current);
    }
    self.current.insert(key, value);
  }

  #[cfg(test)]
  fn len(&self) -> usize {
    self.current.len() + self.previous.len()
  }
}

/// Width of a text on one line, memoized like `ellipsize` (`menu::text_width` goes through it too).
pub(crate) fn text_width(content: &str, size: f32, font: Font) -> f32 {
  const CAPACITY: usize = 512;
  type Key = (String, u32, Font);
  thread_local! {
    static CACHE: RefCell<Generations<Key, f32>> = RefCell::new(Generations::new(CAPACITY));
  }
  let key = (content.to_string(), size.to_bits(), font);
  if let Some(hit) = CACHE.with_borrow_mut(|cache| cache.get(&key)) {
    return hit;
  }
  let width = text_width_uncached(content, size, font);
  CACHE.with_borrow_mut(|cache| cache.insert(key, width));
  width
}

#[expect(
  clippy::disallowed_methods,
  reason = "reference measurement, behind the bounded caches of `text_width` and `ellipsize` (whose binary search calls this measurement directly)"
)]
fn text_width_uncached(content: &str, size: f32, font: Font) -> f32 {
  Paragraph::with_text(advanced_text::Text {
    content,
    bounds: Size::new(f32::INFINITY, f32::INFINITY),
    size: Pixels(size),
    line_height: advanced_text::LineHeight::default(),
    font,
    align_x: advanced_text::Alignment::Default,
    align_y: Vertical::Top,
    shaping: advanced_text::Shaping::Advanced,
    wrapping: advanced_text::Wrapping::None,
  })
  .min_bounds()
  .width
}

/// `text-overflow: ellipsis`: the longest prefix that fits with "…" in `max` (rounded down to the pixel, so the
/// result is at most `max` and the cache key does not vary with sub-pixel layout noise).
pub(crate) fn ellipsize(content: &str, size: f32, font: Font, max: f32) -> String {
  const CAPACITY: usize = 512;
  type Key = (String, u32, Font, u32);
  thread_local! {
    static CACHE: RefCell<Generations<Key, String>> = RefCell::new(Generations::new(CAPACITY));
  }
  let max = max.floor();
  let key = (content.to_string(), size.to_bits(), font, max.to_bits());
  if let Some(hit) = CACHE.with_borrow_mut(|cache| cache.get(&key)) {
    return hit;
  }
  let shortened = ellipsize_uncached(content, size, font, max);
  CACHE.with_borrow_mut(|cache| cache.insert(key, shortened.clone()));
  shortened
}

fn ellipsize_uncached(content: &str, size: f32, font: Font, max: f32) -> String {
  if text_width(content, size, font) <= max {
    return content.to_string();
  }
  let chars: Vec<char> = content.chars().collect();
  let (mut low, mut high) = (0, chars.len());
  while low < high {
    let mid = (low + high).div_ceil(2);
    let candidate: String = chars[..mid].iter().collect::<String>() + "\u{2026}";
    if text_width_uncached(&candidate, size, font) <= max {
      low = mid;
    } else {
      high = mid - 1;
    }
  }
  chars[..low].iter().collect::<String>() + "\u{2026}"
}

/// Cover (`#right-panel-cover`) or, without image, `#right-panel-fallback`: `surface-container`,
/// `--md-shape-corner-l` corners, 36 px play icon.
fn cover<'a>(app: &App, roles: Roles, track: &Track, side: f32) -> Element<'a, Message> {
  let url = app.cover_of(track);
  let handle = url.as_deref().and_then(|url| {
    app
      .panel_cover_size()
      .and_then(|size| app.images.full(url, size))
      .or_else(|| app.images.get(&ImageKey::new(url, SIZE_CARD)))
  });
  match handle {
    Some(handle) => image(handle.clone())
      .width(side)
      .height(side)
      .content_fit(ContentFit::Cover)
      .border_radius(tokens::radius::L)
      .into(),
    None => {
      let fallback = url.is_none().then(|| {
        container(icons::glyph_px(icons::COVER_FALLBACK, 36.0))
          .center(Fill)
          .style(move |_| container::Style::default().color(roles.outline))
      });
      let base = container(fallback.map_or_else(|| space().into(), Element::from))
        .width(side)
        .height(side)
        .style(move |_| {
          container::Style::default()
            .background(roles.container)
            .border(border::rounded(tokens::radius::L))
        });
      base.into()
    }
  }
}

/// Artiste : un lien par nom (`renderClickableArtists`), graisse 500.
fn artist_row<'a>(i18n: &I18n, raw: &str, size: f32, line: f32) -> Element<'a, Message> {
  let names = split_artists(raw);
  let last = names.len().saturating_sub(1);
  let parts = names.into_iter().enumerate().map(|(index, name)| {
    let shown = i18n.name(&name);
    let label = if index < last {
      format!("{shown},")
    } else {
      shown.to_string()
    };
    mouse_area(
      text(label)
        .size(size)
        .font(fonts::MEDIUM)
        .line_height(LineHeight::Absolute(Pixels(line)))
        .shaping(Shaping::Advanced)
        .wrapping(text::Wrapping::None),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(Message::Ui(UiMessage::OpenArtist(name)))
    .into()
  });
  Row::with_children(parts)
    .spacing(tokens::css(4.0))
    .clip(true)
    .into()
}

/// `.right-panel-artwork-box`: cover, title and artist centered. A low window shrinks the cover, then drops it with its
/// title, which the bar shows too: the commands of the lyrics would cover it.
fn artwork<'a>(
  app: &'a App,
  roles: Roles,
  track: &Track,
  width_css: f32,
) -> Option<Element<'a, Message>> {
  let window = app.window.layout_size().unwrap_or(DEFAULT_WINDOW).height;
  let side = rp::fitted_cover_side(width_css, window)?;
  let title_height = rp::TITLE_TEXT * rp::TEXT_LINE;
  let artist_height = rp::ARTIST_TEXT * rp::TEXT_LINE;
  let available = tokens::css(width_css) - rp::PADDING_SIDE * 2.0;
  let title = app.i18n.name(track.title_text());
  let title = ellipsize(title, rp::TITLE_TEXT, fonts::MEDIUM, available);
  let title = container(
    text(title)
      .size(rp::TITLE_TEXT)
      .font(fonts::MEDIUM)
      .line_height(LineHeight::Absolute(Pixels(title_height)))
      .shaping(Shaping::Advanced)
      .wrapping(text::Wrapping::None),
  )
  .style(move |_| container::Style::default().color(roles.on_surface));
  let artist = artist_row(
    &app.i18n,
    track.artist.as_deref().unwrap_or(""),
    rp::ARTIST_TEXT,
    artist_height,
  );
  let artist = container(artist).style(move |_| container::Style::default().color(roles.variant));
  let meta = column![title, artist]
    .spacing(rp::META_GAP)
    .align_x(Horizontal::Center);
  let meta = container(meta)
    .width(Fill)
    .center_x(Fill)
    .padding(Padding {
      left: rp::PADDING_SIDE,
      right: rp::PADDING_SIDE,
      ..Padding::ZERO
    })
    .clip(true);
  let cover = container(cover(app, roles, track, side)).center_x(Fill);
  Some(
    column![cover, meta]
      .spacing(rp::ARTWORK_GAP)
      .width(Fill)
      .into(),
  )
}

/// Views of the column, in the order of their tabs, and whether they need a track.
const VIEWS: [(&str, SidePanel, &str, bool); 3] = [
  ("side-tab-next", SidePanel::Next, "Next up", true),
  ("side-tab-lyrics", SidePanel::Lyrics, "Lyrics", true),
  ("side-tab-jam", SidePanel::Jam, "Jam", false),
];

/// The views of the column and its cross. The tab already shown does nothing: the cross and the bar buttons close.
fn side_tabs<'a>(app: &App, c: Roles, shown: SidePanel) -> Element<'a, Message> {
  let roles = super::home::Roles::of(app);
  let playing = app.player.current.is_some();
  let tabs = VIEWS
    .into_iter()
    .filter(|&(.., needs_track)| playing || !needs_track)
    .map(|(name, view, label, _)| {
      let active = shown == view;
      let message = if active {
        Message::NoOp
      } else {
        Message::Ui(UiMessage::Side(view))
      };
      named(
        name,
        super::queue_panel::tab(roles, app.i18n.t(label), active, message),
      )
    });
  // A narrow column, or long names, take a second row rather than squeeze the last tab out.
  let tabs = Row::with_children(tabs)
    .wrap()
    .vertical_spacing(tokens::sidebar::TABS_GAP);
  container(
    row![
      container(tabs).width(Fill),
      named("side-close", close_button(app, c))
    ]
    .align_y(Vertical::Top),
  )
  .padding([0.0, rp::TABS_INSET])
  .into()
}

/// What stands under the tabs of the column. Under the expanded player, which has the same views, nothing is built;
/// while it rises, only the lyrics are gone, laid out for it.
fn content<'a>(app: &'a App, shown: SidePanel) -> Element<'a, Message> {
  let covered = app.expanded_shown() && !app.ui.expanded.running(app.now);
  if covered || (shown == SidePanel::Lyrics && app.expanded_open()) {
    return space().height(Fill).into();
  }
  view_content(app, shown)
}

/// The view `shown`, in the column or in the expanded player.
pub(super) fn view_content<'a>(app: &'a App, shown: SidePanel) -> Element<'a, Message> {
  match shown {
    SidePanel::Next => return super::queue_panel::list(app, super::home::Roles::of(app)),
    SidePanel::Sound => return super::sound_panel::view(app),
    SidePanel::Jam => return super::jam_panel::view(app),
    SidePanel::Lyrics | SidePanel::Closed => {}
  }
  // `openTvKaraoke` moves `#lyrics-container` into `.tv-karaoke-content`: the panel keeps its cover and title, without lines.
  let lines: Element<'_, Message> = if app.lyrics.tvk_open {
    space().into()
  } else {
    panel_lyrics(app)
  };
  container(lines)
    .width(Fill)
    .height(Fill)
    .padding(Padding {
      left: rp::PADDING_SIDE + rp::LYRICS_PADDING_X,
      right: rp::PADDING_SIDE + rp::LYRICS_PADDING_X,
      ..Padding::ZERO
    })
    .into()
}

/// Round button of `.lyrics-action-btn`: 32 px, white background at 12 %, `primary` on hover.
fn action_button<'a>(
  app: &App,
  roles: Roles,
  glyph: &'a str,
  label: &str,
  message: Message,
) -> Element<'a, Message> {
  let widget = button(container(icons::glyph_px(glyph, rp::ICON)).center(Fill))
    .padding(0)
    .width(rp::BUTTON)
    .height(rp::BUTTON)
    .style(move |_, status| {
      let (fill, label, opacity) = match status {
        button::Status::Hovered => (roles.primary, roles.on_primary, 1.0),
        button::Status::Pressed => (roles.primary, roles.on_primary, 0.85),
        button::Status::Active | button::Status::Disabled => (
          with_alpha(Color::WHITE, rp::BUTTON_FILL),
          roles.on_surface,
          rp::BUTTON_OPACITY,
        ),
      };
      button::Style {
        background: Some(Background::Color(with_alpha(fill, opacity))),
        text_color: with_alpha(label, opacity),
        border: border::rounded(rp::BUTTON / 2.0),
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  tip(
    focusable(widget)
      .on_activate(Some(message))
      .radius(rp::BUTTON / 2.0)
      .into(),
    app.i18n.t(label),
  )
}

/// `#btn-lyrics-mode` : pastille `surface-container`, texte de 11 px par `--font-scale`.
fn mode_button<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let message = Message::Lyrics(LyricsMessage::ToggleMode);
  let label = app
    .i18n
    .t(if app.lyrics.word_mode { "Word" } else { "Line" });
  let widget = button(
    container(text(label).size(rp::MODE_TEXT).font(fonts::MEDIUM))
      .center_y(Fill)
      .padding([0.0, rp::MODE_PADDING_X]),
  )
  .padding(0)
  .height(rp::BUTTON)
  .style(move |_, status| {
    let (fill, label, opacity) = match status {
      button::Status::Hovered | button::Status::Pressed => (roles.high, roles.on_surface, 1.0),
      button::Status::Active | button::Status::Disabled => {
        (roles.container, roles.variant, rp::BUTTON_OPACITY)
      }
    };
    let style = button::Style {
      background: Some(Background::Color(with_alpha(fill, opacity))),
      text_color: with_alpha(label, opacity),
      border: border::rounded(rp::BUTTON / 2.0),
      ..button::Style::default()
    };
    roles.secondary(style, status)
  })
  .on_press(message.clone());
  tip(
    focusable(widget)
      .on_activate(Some(message))
      .radius(rp::BUTTON / 2.0)
      .into(),
    app.i18n.t("Toggle line mode"),
  )
}

/// `#btn-close-right-panel` : `.btn-icon-pill` de 32 px.
fn close_button<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let message = Message::Ui(UiMessage::Side(SidePanel::Closed));
  let widget = button(container(icons::glyph_px(icons::CLOSE, rp::ICON)).center(Fill))
    .padding(0)
    .width(rp::BUTTON)
    .height(rp::BUTTON)
    .style(move |_, status| {
      let (fill, label, opacity, radius) = match status {
        button::Status::Hovered => (
          overlay(roles.highest, roles.on_surface, 0.08),
          roles.on_surface,
          1.0,
          rp::BUTTON * 0.4,
        ),
        button::Status::Pressed => (
          overlay(roles.highest, roles.on_surface, 0.12),
          roles.on_surface,
          1.0,
          tokens::playbar::PRESSED_RADIUS,
        ),
        button::Status::Active | button::Status::Disabled => (
          roles.container,
          roles.variant,
          rp::BUTTON_OPACITY,
          rp::BUTTON / 2.0,
        ),
      };
      let style = button::Style {
        background: Some(Background::Color(with_alpha(fill, opacity))),
        text_color: with_alpha(label, opacity),
        border: border::rounded(radius),
        ..button::Style::default()
      };
      roles.secondary(style, status)
    })
    .on_press(message.clone());
  tip(
    focusable(widget)
      .on_activate(Some(message))
      .radius(rp::BUTTON / 2.0)
      .into(),
    app.i18n.t("Close panel"),
  )
}

/// Commands of the lyrics: edit, sync, translate, full screen, word or line, image.
pub(super) fn lyrics_actions<'a>(app: &'a App) -> Row<'a, Message> {
  let roles = Roles::of(app);
  let lyric = Message::Lyrics;
  let mut actions = Row::new()
    .spacing(rp::HEADER_GAP)
    .align_y(Vertical::Center)
    .push(named(
      "lyrics-edit",
      action_button(
        app,
        roles,
        icons::LYRICS_EDIT,
        "Edit lyrics",
        lyric(LyricsMessage::OpenEditor),
      ),
    ))
    .push(named(
      "lyrics-sync",
      action_button(
        app,
        roles,
        icons::LYRICS_SYNC,
        "Sync lyrics",
        lyric(LyricsMessage::OpenSync),
      ),
    ));
  if app.translation_available() {
    actions = actions.push(named(
      "lyrics-translate",
      action_button(
        app,
        roles,
        icons::LYRICS_TRANSLATE,
        "Translate lyrics",
        lyric(LyricsMessage::ToggleTranslate),
      ),
    ));
  }
  if app.lyrics.is_synced() {
    actions = actions
      .push(named(
        "lyrics-fullscreen",
        action_button(
          app,
          roles,
          icons::LYRICS_FULLSCREEN,
          "Fullscreen karaoke",
          lyric(LyricsMessage::OpenTvk),
        ),
      ))
      .push(mode_button(app, roles));
  }
  actions.push(named(
    "lyrics-share",
    action_button(
      app,
      roles,
      icons::SHARE,
      "Create an image",
      Message::Share(ShareMessage::Open),
    ),
  ))
}

/// `.right-panel-header-actions`: commands of the lyrics, in a floating pill over the top of the cover, centered.
fn header<'a>(app: &'a App, roles: Roles) -> Element<'a, Message> {
  // A narrow column takes the buttons on two rows rather than squeeze the last ones out.
  let actions = lyrics_actions(app)
    .wrap()
    .vertical_spacing(rp::HEADER_GAP)
    .align_x(Horizontal::Center);
  let pill = container(actions)
    .padding([rp::HEADER_PADDING_Y, rp::HEADER_PADDING_X])
    .style(move |_| {
      container::Style::default()
        .background(with_alpha(roles.highest, rp::HEADER_ALPHA))
        .border(border::rounded(
          (rp::BUTTON + rp::HEADER_PADDING_Y * 2.0) / 2.0,
        ))
    });
  container(pill)
    .width(Fill)
    .align_x(Horizontal::Center)
    .padding(Padding {
      top: rp::HEADER_TOP,
      left: rp::HEADER_INSET,
      right: rp::HEADER_INSET,
      bottom: 0.0,
    })
    .into()
}

/// Space of `#right-panel` when hidden: zero width, the grid gap stays.
#[must_use]
pub fn hidden<'a>() -> Element<'a, Message> {
  space().width(0).height(Fill).into()
}

impl App {
  /// Size of the large cover for the pixels the panel covers, if the one of every track is not enough: on a screen
  /// scaled by 125 % or more.
  #[must_use]
  pub fn panel_cover_size(&self) -> Option<u32> {
    if self.side_shown() != SidePanel::Lyrics {
      return None;
    }
    let window = self.window.layout_size().unwrap_or(DEFAULT_WINDOW).height;
    let side = rp::fitted_cover_side(self.settings.visual.right_panel_width, window)?;
    let pixels = side * self.pixel_scale();
    (pixels > SIZE_CARD as f32).then(|| crate::images::full_size(pixels))
  }
}

/// Panneau de droite.
#[must_use]
pub fn panel(app: &App) -> Element<'_, Message> {
  let shown = app.side_shown();
  if shown == SidePanel::Closed {
    return hidden();
  }
  // The cover is that of the bar, larger: it goes with the lyrics, the other views need the height.
  let lyrics = (shown == SidePanel::Lyrics)
    .then_some(app.player.current.as_ref())
    .flatten();
  let roles = Roles::of(app);
  let width_css = app.settings.visual.right_panel_width;
  let body = Column::new()
    .push(side_tabs(app, roles, shown))
    .push(lyrics.and_then(|track| artwork(app, roles, track, width_css)))
    .push(content(app, shown))
    .spacing(rp::GAP)
    .height(Fill);
  let content = container(body).width(Fill).height(Fill).padding(Padding {
    top: rp::PADDING_TOP,
    bottom: rp::PADDING_BOTTOM,
    ..Padding::ZERO
  });
  let mut layers = stack![].width(Fill).height(Fill);
  layers = layers.push(content);
  if lyrics.is_some() && app.ui.panel_controls.visible {
    layers = layers.push(header(app, roles));
  }
  let immersive = app.immersive_active();
  let floats = app.panel_floats();
  let panel_alpha = if floats {
    app.immersive_panel_alpha().max(rp::OVER_PAGE_ALPHA)
  } else {
    app.immersive_panel_alpha()
  };
  let fill = background(app);
  let surface = container(
    mouse_area(layers)
      .on_enter(Message::Ui(UiMessage::PanelMoved))
      .on_move(|_| Message::Ui(UiMessage::PanelMoved))
      .on_exit(Message::Ui(UiMessage::PanelLeft)),
  )
  .width(tokens::css(width_css))
  .height(Fill)
  .clip(true)
  .style(move |_: &Theme| {
    let bg = if immersive {
      Color {
        a: panel_alpha,
        ..fill
      }
    } else {
      fill
    };
    let shadow = if floats {
      Shadow {
        color: Color::from_rgba(0.0, 0.0, 0.0, 0.5),
        offset: Vector::ZERO,
        blur_radius: tokens::css(24.0),
      }
    } else {
      Shadow::default()
    };
    container::Style {
      shadow,
      ..container::Style::default().background(bg).border(Border {
        radius: rp::RADIUS.into(),
        color: if immersive {
          with_alpha(roles.on_surface, 0.08)
        } else {
          Color::TRANSPARENT
        },
        width: if immersive { 1.0 } else { 0.0 },
      })
    }
  });
  container(named("side-panel", surface))
    .height(Fill)
    .width(Length::Shrink)
    .padding(Padding {
      bottom: rp::MARGIN_BOTTOM,
      ..Padding::ZERO
    })
    .into()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_cover_follows_the_clamps_of_riff() {
    assert!((rp::cover_side(340.0) - tokens::css(304.0)).abs() < 1e-3);
    assert!((rp::cover_side(260.0) - tokens::css(240.0)).abs() < 1e-3);
    assert!((rp::cover_side(720.0) - tokens::css(320.0)).abs() < 1e-3);
  }

  #[test]
  fn the_content_zone_starts_under_the_tabs_and_ends_above_the_bar() {
    let window = 1080.0;
    let zone = window - rp::chrome_height(340.0);
    // The 455 px of the lyrics alone in Riff, whose 56 px above the cover now hold the tabs and their gap.
    let tabs = rp::PADDING_TOP + tokens::sidebar::TAB_HEIGHT + rp::GAP;
    assert!(
      (zone - (455.0 + tokens::css(56.0) - tabs)).abs() < 4.0,
      "zone {zone}"
    );
  }

  #[test]
  fn a_scaled_screen_asks_for_a_sharper_cover() {
    let mut app = App::new(
      crate::window::PersistedWindowState::default(),
      crate::settings::NativeSettings::default(),
      I18n::default(),
    );
    app.player.current = Some(Track::default());
    app.window.size = Some(Size::new(1920.0, 1080.0));
    app.settings.side_panel = SidePanel::Lyrics;
    let mut at = |scale: f32| {
      app.window.scale = Some(scale);
      app.panel_cover_size()
    };
    assert_eq!(at(1.0), None);
    assert_eq!(at(1.5), Some(480));
    assert_eq!(at(2.0), Some(720));
    app.settings.side_panel = SidePanel::Next;
    assert_eq!(app.panel_cover_size(), None);
  }

  #[test]
  fn a_low_window_shrinks_the_cover_then_drops_it() {
    let full = rp::cover_side(340.0);
    assert_eq!(rp::fitted_cover_side(340.0, 1080.0), Some(full));
    let small = rp::fitted_cover_side(340.0, 720.0).expect("a cover");
    assert!(small < full, "{small}");
    // A 911 x 464 window: no room for a cover above the content.
    assert_eq!(rp::fitted_cover_side(340.0, 464.0), None);
  }

  #[test]
  fn a_long_title_is_cut_with_an_ellipsis_that_fits() {
    fonts::load_for_tests();
    let font = fonts::MEDIUM;
    let long = "Instant Crush (feat. Julian Casablancas) et encore beaucoup plus de texte";
    let max = 200.0;
    let cut = ellipsize(long, 19.0, font, max);
    assert!(cut.ends_with('\u{2026}') && cut.len() < long.len());
    assert!(text_width(&cut, 19.0, font) <= max);
    assert_eq!(ellipsize("Court", 19.0, font, max), "Court");
  }

  #[test]
  fn ellipsize_ignores_the_fraction_of_the_limit_and_fits_it() {
    fonts::load_for_tests();
    let font = fonts::MEDIUM;
    let long = "Instant Crush (feat. Julian Casablancas) et encore beaucoup plus de texte";
    let base = ellipsize(long, 19.0, font, 100.0);
    assert_eq!(ellipsize(long, 19.0, font, 100.4), base);
    assert_eq!(ellipsize(long, 19.0, font, 100.9), base);
    for max in [100.0, 100.4, 100.9] {
      assert!(text_width(&ellipsize(long, 19.0, font, max), 19.0, font) <= max);
    }
  }

  #[test]
  fn two_generations_keep_the_previous_one_readable_and_stay_bounded() {
    let mut cache = Generations::<u32, u32>::new(512);
    for key in 1..=513 {
      cache.insert(key, key);
    }
    assert_eq!(cache.get(&1), Some(1));
    let mut cache = Generations::<u32, u32>::new(512);
    for key in 1..=1025 {
      cache.insert(key, key);
    }
    assert_eq!(cache.get(&1), None);
    assert_eq!(cache.get(&1025), Some(1025));
    assert!(cache.len() <= 1024);
  }

  #[test]
  fn a_promoted_entry_survives_the_next_rotation() {
    let mut cache = Generations::<u32, u32>::new(2);
    cache.insert(1, 1);
    cache.insert(2, 2);
    cache.insert(3, 3);
    assert_eq!(cache.get(&1), Some(1));
    cache.insert(4, 4);
    cache.insert(5, 5);
    assert_eq!(cache.get(&1), Some(1));
    assert_eq!(cache.get(&2), None);
    assert!(cache.len() <= 4);
  }
}
