//! Compact mode of the main window (`body.mini` of Riff): 28 px title bar, then
//! `.playbar` as a grid (cover, title and artist, controls, wavy line) and, when `#btn-mini-lyrics` is
//! active, `#mini-lyrics-container` between the controls and the wavy line. Sizes follow `vmin`: see
//! [`compact::Metrics`].

use super::chrome::{tip, tips};
use super::home::blend;
use super::playbar::{PROFILES, Scrubber, state_radius};
use super::right_panel::ellipsize;
use super::sidebar::{faded as alpha, rgb};
use super::window_frame::overlay;
use crate::app::{App, Message, slot};
use crate::images::{ImageKey, SIZE_CARD};
use crate::lyrics::model::WordState;
use crate::lyrics::tvk::LineLook;
use crate::theme::tokens::compact;
use crate::theme::{fonts, icons, tokens};
use crate::ui::PlayerMessage;
use crate::user_data::Track;
use crate::visuals::canvas::{CoverLayer, ShapeCover, shape_radii};
use crate::visuals::playbar::scrub_extent;
use crate::widgets::button::glass_at;
use crate::widgets::focus::focusable;
use crate::window::{Action, MINI_SIZE};
use iced::alignment::{Horizontal, Vertical};
use iced::widget::text::{LineHeight, Span};
use iced::widget::{
  Stack, button, canvas, column, container, image, mouse_area, rich_text, row, space, stack, text,
};
use iced::{Background, Color, Element, Fill, Font, Padding, Theme, border};

/// Riff color roles used by the compact mode (`--md-sys-color-*`).
#[derive(Clone, Copy)]
struct Roles {
  on_surface: Color,
  variant: Color,
  outline: Color,
  high: Color,
  highest: Color,
  primary: Color,
  on_primary: Color,
  error: Color,
  on_error: Color,
  /// `body`: title bar background.
  page: Color,
  /// `.playbar` background: `#1a1a1a` measured on 17a (`surface-container-low`, `tokens.json:72`); an earlier rule asking for `surface-container` (#212121) is overridden.
  panel: Color,
  /// [`App::glass_buttons`].
  glass: bool,
}

impl Roles {
  fn of(app: &App) -> Self {
    let s = &app.theme.scheme;
    Self {
      on_surface: rgb(s.on_surface),
      variant: rgb(s.on_surface_variant),
      outline: rgb(s.outline),
      high: rgb(s.surface_container_high),
      highest: rgb(s.surface_container_highest),
      primary: rgb(s.primary),
      on_primary: rgb(s.on_primary),
      error: rgb(s.error),
      on_error: rgb(s.on_error),
      page: rgb(s.surface_dim),
      panel: rgb(s.surface_container_low),
      glass: app.glass_buttons(),
    }
  }
}

fn player(message: PlayerMessage) -> Message {
  Message::Player(message)
}

#[must_use]
pub fn view(app: &App) -> Element<'_, Message> {
  let roles = Roles::of(app);
  let size = app.window.size.unwrap_or(MINI_SIZE);
  let metrics = compact::Metrics::of(size.width, size.height);
  let immersive = app.immersive_active();
  let page = column![
    titlebar(app, roles),
    playbar(app, roles, &metrics, size.height)
  ]
  .width(Fill)
  .height(Fill);
  let content = container(page).width(Fill).height(Fill).style(move |_| {
    if immersive {
      container::Style::default()
    } else {
      container::Style::default().background(roles.page)
    }
  });
  // Same places whatever is shown: the timer a hover starts must not recreate the buttons.
  let layers = Stack::new()
    .width(Fill)
    .height(Fill)
    .push(slot(
      immersive.then(|| super::backdrop::immersive_layer(app)),
    ))
    .push(content)
    .push(slot(
      app
        .main_ticker()
        .then(|| crate::app::ticker(app.frame_period())),
    ));
  crate::window::frame(layers.into(), app.window.is_maximized, Message::Chrome)
}

/// Title bar button (`.titlebar-btn.win-btn`): background on hover only, red for close.
fn title_button<'a>(
  glyph: &'a str,
  message: Message,
  roles: Roles,
  closes: bool,
  lit: bool,
) -> Element<'a, Message> {
  let content = container(icons::glyph_px(glyph, compact::BUTTON_ICON)).center(Fill);
  let widget = button(content)
    .padding(0)
    .width(compact::BUTTON_WIDTH)
    .height(compact::BUTTON_HEIGHT)
    .style(move |_, status| {
      let (fill, label) = if closes {
        (roles.error, roles.on_error)
      } else {
        (roles.high, roles.on_surface)
      };
      let (background, text_color) = match status {
        button::Status::Hovered => (Some(overlay(fill, roles.on_surface, 0.08)), label),
        button::Status::Pressed => (Some(overlay(fill, roles.on_surface, 0.12)), label),
        // `body.mini.mini-lyrics-on #btn-mini-lyrics` : `color: primary`.
        button::Status::Active | button::Status::Disabled if lit => (None, roles.primary),
        button::Status::Active | button::Status::Disabled => (None, roles.variant),
      };
      button::Style {
        background: background.map(Background::Color),
        text_color,
        border: border::rounded(if background.is_some() {
          compact::BUTTON_HOVER_RADIUS
        } else {
          compact::BUTTON_HEIGHT / 2.0
        }),
        ..button::Style::default()
      }
    })
    .on_press(message.clone());
  focusable(widget)
    .on_activate(Some(message))
    .radius(compact::BUTTON_HOVER_RADIUS)
    .into()
}

/// `#titlebar` in compact mode: drag area, then lyrics, mini player, minimize, maximize, close.
fn titlebar(app: &App, roles: Roles) -> Element<'_, Message> {
  let chrome = Message::Chrome;
  let maximize = if app.window.is_maximized {
    icons::RESTORE
  } else {
    icons::MAXIMIZE
  };
  let controls = row![
    tip(
      title_button(
        icons::MINI_LYRICS,
        Message::ToggleMiniLyrics,
        roles,
        false,
        app.window.mini_lyrics
      ),
      app.i18n.t("Lyrics")
    ),
    tip(
      title_button(
        icons::MINI_PLAYER,
        Message::ToggleMiniMode,
        roles,
        false,
        false
      ),
      app.i18n.t("Compact mini player")
    ),
    tip(
      title_button(
        icons::MINIMIZE,
        chrome(Action::Minimize),
        roles,
        false,
        false
      ),
      app.i18n.t(tips::MINIMIZE)
    ),
    tip(
      title_button(
        maximize,
        chrome(Action::ToggleMaximize),
        roles,
        false,
        false
      ),
      app.i18n.t(tips::maximize(app.window.is_maximized))
    ),
    tip(
      title_button(icons::WIN_CLOSE, chrome(Action::Close), roles, true, false),
      app.i18n.t(tips::CLOSE)
    ),
  ]
  .spacing(compact::BUTTON_GAP)
  .align_y(Vertical::Center);
  let drag = mouse_area(container(space()).width(Fill).height(Fill)).on_press(chrome(Action::Drag));
  row![drag, controls]
    .padding([0.0, compact::TITLEBAR_PADDING])
    .align_y(Vertical::Center)
    .height(compact::TITLEBAR_HEIGHT)
    .into()
}

/// Control button: centered glyph, keyboard focus, activation by message.
fn control<'a>(
  glyph: &'a str,
  message: Message,
  size: f32,
  radius: f32,
  style: impl Fn(&Theme, button::Status) -> button::Style + 'a,
) -> Element<'a, Message> {
  let widget = button(container(icons::glyph(glyph, 16.0)).center(Fill))
    .padding(0)
    .width(size)
    .height(size)
    .style(style)
    .on_press(message.clone());
  focusable(widget)
    .on_activate(Some(message))
    .radius(radius)
    .into()
}

/// `#btn-prev`, `#btn-next` : `surface-container-high`, texte `on-surface`.
fn skip<'a>(glyph: &'a str, message: Message, roles: Roles, size: f32) -> Element<'a, Message> {
  control(glyph, message, size, size / 2.0, move |_, status| {
    let share = match status {
      button::Status::Hovered => 0.08,
      button::Status::Pressed => 0.12,
      _ => 0.0,
    };
    let base = if share > 0.0 {
      roles.highest
    } else {
      roles.high
    };
    let style = button::Style {
      background: Some(Background::Color(overlay(base, roles.on_surface, share))),
      text_color: roles.on_surface,
      border: border::rounded(state_radius(size, status)),
      ..button::Style::default()
    };
    if roles.glass {
      glass_at(style, roles.on_surface, status)
    } else {
      style
    }
  })
}

/// `.btn-play-pause`: `primary` (92 % on hover, mixed with white).
fn play<'a>(app: &App, glyph: &'a str, roles: Roles, size: f32) -> Element<'a, Message> {
  let playing = app.playback.is_playing;
  let radius = if playing {
    compact::PLAY_RADIUS_PLAYING
  } else {
    compact::PLAY_RADIUS_PAUSED
  };
  control(
    glyph,
    player(PlayerMessage::TogglePlay),
    size,
    radius,
    move |_, status| {
      let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
      let fill = if hovered {
        blend(roles.primary, Color::WHITE, 0.92)
      } else {
        roles.primary
      };
      button::Style {
        background: Some(Background::Color(fill)),
        text_color: roles.on_primary,
        border: border::rounded(radius),
        ..button::Style::default()
      }
    },
  )
}

fn controls<'a>(app: &App, roles: Roles, metrics: &compact::Metrics) -> Element<'a, Message> {
  let play_glyph = if app.player.loading || app.playback.buffering {
    "\u{2026}"
  } else if app.playback.is_playing {
    icons::PAUSE
  } else {
    icons::PLAY
  };
  let prev = container(tip(
    skip(
      icons::PREVIOUS,
      player(PlayerMessage::Prev),
      roles,
      metrics.control,
    ),
    app.i18n.t(tips::PREVIOUS),
  ))
  .padding(Padding {
    left: compact::SKIP_MARGIN,
    ..Padding::ZERO
  });
  let next = container(tip(
    skip(
      icons::NEXT,
      player(PlayerMessage::Next),
      roles,
      metrics.control,
    ),
    app.i18n.t(tips::NEXT),
  ))
  .padding(Padding {
    right: compact::SKIP_MARGIN,
    ..Padding::ZERO
  });
  let play = container(tip(
    play(app, play_glyph, roles, metrics.play),
    app.i18n.t(tips::play(app.playback.is_playing)),
  ))
  .center_x(compact::PLAY_WRAPPER)
  .center_y(metrics.play);
  row![prev, play, next]
    .spacing(compact::CONTROLS_GAP)
    .align_y(Vertical::Center)
    .into()
}

/// Track cover: square with 12 px corners, or shape (`#m3c-canvas`) brought down to the cover size.
fn cover<'a>(app: &App, roles: Roles, track: &Track, side: f32) -> Element<'a, Message> {
  let picture = app
    .cover_of(track)
    .and_then(|url| app.images.get(&ImageKey::new(&url, SIZE_CARD)).cloned());
  if !app.m3_cover_on() || app.lyrics.tvk_open {
    // `body.mini .artwork-wrapper` : `border-radius: var(--md-shape-corner-medium)`.
    return match picture {
      Some(handle) => image(handle)
        .width(side)
        .height(side)
        .content_fit(iced::ContentFit::Cover)
        .border_radius(tokens::radius::M)
        .into(),
      None => container(space())
        .width(side)
        .height(side)
        .style(move |_| {
          container::Style::default()
            .background(roles.highest)
            .border(border::rounded(tokens::radius::M))
        })
        .into(),
    };
  }
  let progress = app.ring_progress();
  let hover = app.visuals.shape.hover_progress;
  let immersive = app.immersive_active();
  let program = ShapeCover {
    radii: shape_radii(&app.visuals.shape, &PROFILES),
    rotation: app.visuals.shape.rotation,
    phase: app.visuals.shape.phase,
    progress,
    has_image: picture.is_some(),
    ring: roles.primary,
    background: roles.panel,
    fill: roles.highest,
    cover: side * compact::SHAPE_SHARE,
    hover,
    unit: side / crate::visuals::canvas::CANVAS_CSS,
    center: None,
    layer: CoverLayer::Both,
    mask_exterior: !immersive,
  };
  let shape = canvas(program).width(side).height(side);
  // `#playbar-artwork-wrapper` is the cover square: it does not move during hover.
  let hitbox = mouse_area(space().width(side).height(side))
    .on_enter(Message::Ui(crate::ui::UiMessage::CoverHover(true)))
    .on_exit(Message::Ui(crate::ui::UiMessage::CoverHover(false)));
  match picture {
    Some(handle) => {
      // `imgSize = Math.ceil(currentCover * 1.06)` for a 70 px cover out of 120, lifted 4 px out of 120.
      let scale = if immersive {
        1.0
      } else {
        tokens::halo::IMAGE_SCALE
      };
      let under =
        (side * compact::SHAPE_SHARE * (1.0 + tokens::halo::HOVER_SCALE * hover) * scale).ceil();
      let mut picture = image(handle)
        .width(under)
        .height(under)
        .content_fit(iced::ContentFit::Cover);
      if immersive {
        picture = picture.border_radius(under / 2.0);
      }
      let under = container(picture)
        .padding(Padding {
          bottom: 2.0 * tokens::halo::HOVER_LIFT * side / 120.0 * hover,
          ..Padding::ZERO
        })
        .center(side);
      stack![under, shape, hitbox].into()
    }
    None => stack![shape, hitbox].into(),
  }
}

/// Title and artist (`.track-meta`): centered column, `gap: 2px`, text clipped by "…".
fn meta<'a>(
  app: &App,
  roles: Roles,
  metrics: &compact::Metrics,
  width: f32,
) -> Element<'a, Message> {
  let (title, artist) = match app.player.current.as_ref() {
    Some(track) => (
      app.i18n.name(track.title_text()).to_string(),
      app
        .i18n
        .name(track.artist.as_deref().unwrap_or_default())
        .to_string(),
    ),
    None => (
      app.i18n.t("No track playing"),
      app.i18n.t("Select a track to listen"),
    ),
  };
  let title = text(ellipsize(&title, metrics.title, fonts::SEMIBOLD, width))
    .size(metrics.title)
    .font(fonts::SEMIBOLD)
    .line_height(LineHeight::Relative(tokens::playbar::LINE_HEIGHT))
    .wrapping(text::Wrapping::None)
    .color(roles.on_surface);
  // `body.mini .track-artist` : `opacity: 0.7`.
  let artist = text(ellipsize(&artist, metrics.artist, fonts::UI, width))
    .size(metrics.artist)
    .line_height(LineHeight::Relative(tokens::playbar::LINE_HEIGHT))
    .wrapping(text::Wrapping::None)
    .color(blend(roles.variant, roles.panel, 0.7));
  column![title, artist]
    .spacing(compact::META_GAP)
    .width(width)
    .into()
}

/// Wavy line `#squiggly-canvas`: 18 px tall, 40 px bitmap squashed.
fn scrubber<'a>(app: &App, roles: Roles) -> Element<'a, Message> {
  let (duration, shown) = scrub_extent(app);
  let program = Scrubber {
    duration,
    progress: app.scrub_progress(duration, shown),
    glide: app.scrub_glide(),
    phase: app.wave_phase(),
    wavy: app.wavy_progress_on(),
    primary: roles.primary,
    track: roles.on_surface,
    squash: compact::SCRUBBER_HEIGHT / tokens::css(compact::SCRUBBER_BITMAP_HEIGHT),
  };
  container(canvas(program).width(Fill).height(compact::SCRUBBER_HEIGHT))
    .padding(Padding {
      bottom: compact::SCRUBBER_PADDING,
      ..Padding::ZERO
    })
    .into()
}

/// `.playbar` in compact mode: three-column grid (cover, title, controls), then a lyrics line
/// (optional), then the wavy line.
fn playbar<'a>(
  app: &'a App,
  roles: Roles,
  metrics: &compact::Metrics,
  window_height: f32,
) -> Element<'a, Message> {
  let width = app.window.size.unwrap_or(MINI_SIZE).width;
  let lyrics_on = app.window.mini_lyrics;
  let cell = metrics.cover + 2.0 * compact::COVER_MARGIN;
  // With lyrics, the first row measures on 17b 4 CSS px less than cover + 2 margins: the bottom margin
  // of the cover does not count there (deduced from the position of the lyrics, the CSS rule read gives 4 px more).
  let below = if lyrics_on {
    0.0
  } else {
    compact::COVER_MARGIN
  };
  let cell_height = cell - compact::COVER_MARGIN + below;
  let cover: Element<'a, Message> = match app.player.current.as_ref() {
    Some(track) => container(cover(app, roles, track, metrics.cover))
      .padding(Padding {
        top: compact::COVER_MARGIN,
        right: compact::COVER_MARGIN,
        bottom: below,
        left: compact::COVER_MARGIN,
      })
      .into(),
    None => space().width(cell).height(cell_height).into(),
  };
  let meta_width =
    (width - 2.0 * metrics.pad_x - cell - 2.0 * metrics.col_gap - metrics.controls_width())
      .max(0.0);
  let top = row![
    cover,
    container(meta(app, roles, metrics, meta_width)).center_y(Fill),
    container(controls(app, roles, metrics)).align_right(Fill),
  ]
  .spacing(metrics.col_gap)
  .align_y(Vertical::Center);
  let mut grid = column![].spacing(metrics.row_gap);
  if lyrics_on {
    let chrome = compact::TITLEBAR_HEIGHT
      + metrics.pad_top
      + metrics.pad_bottom
      + cell_height
      + 2.0 * metrics.row_gap
      + compact::SCRUBBER_HEIGHT
      + compact::SCRUBBER_PADDING;
    let area = (window_height - chrome).max(0.0);
    grid = grid
      .push(top.height(cell_height))
      .push(lyrics(app, roles, area))
      .push(scrubber(app, roles));
  } else {
    grid = grid.push(top.height(Fill)).push(scrubber(app, roles));
  }
  let immersive = app.immersive_active();
  let panel_alpha = app.immersive_panel_alpha();
  container(grid)
    .padding(Padding {
      top: metrics.pad_top,
      right: metrics.pad_x,
      bottom: metrics.pad_bottom,
      left: metrics.pad_x,
    })
    .width(Fill)
    .height(Fill)
    .style(move |_| {
      let bg = if immersive {
        Color {
          a: (panel_alpha * 0.75).min(0.85),
          ..roles.panel
        }
      } else {
        roles.panel
      };
      container::Style::default().background(bg)
    })
    .into()
}

/// Height of a line of `#mini-lyrics-container`: line height 1.5 and `padding: 3px 0`.
fn line_height(size: f32) -> f32 {
  size * compact::LINE_HEIGHT + 2.0 * compact::LINE_PADDING
}

/// Height of a row: a pause line keeps only its `padding`.
fn row_height(gap: bool, active: bool) -> f32 {
  if gap {
    2.0 * compact::LINE_PADDING
  } else {
    line_height(if active {
      compact::LINE_SIZE_ACTIVE
    } else {
      compact::LINE_SIZE
    })
  }
}

/// First line shown: the active line stays in the middle (centered `scrollTo`), without going past the top
/// or the bottom of the list. Without an active line, the list is at the top.
fn first_line(count: usize, visible: usize, active: Option<usize>) -> usize {
  match active {
    Some(active) => active
      .saturating_sub(visible / 2)
      .min(count.saturating_sub(visible)),
    None => 0,
  }
}

/// `#mini-lyrics-container` : `area` pixels de haut, `padding: 8px 0`.
fn lyrics<'a>(app: &'a App, roles: Roles, area: f32) -> Element<'a, Message> {
  let state = &app.lyrics;
  let inner = (area - 2.0 * compact::LYRICS_PADDING).max(0.0);
  let lines = state
    .lyrics
    .as_ref()
    .filter(|lyrics| !lyrics.lines.is_empty() && state.layout.lines.len() == lyrics.lines.len());
  let Some(lyrics) = lines else {
    // `.mini-lyrics-empty`: centered, `outline` at 0.6.
    return container(
      text(app.i18n.t("No lyrics"))
        .size(compact::LINE_SIZE)
        .font(fonts::MEDIUM)
        .color(alpha(roles.outline, compact::EMPTY_OPACITY)),
    )
    .center(Fill)
    .into();
  };
  let pitch = line_height(compact::LINE_SIZE);
  // The active line is taller (15 px): its space is removed before counting the lines that fit.
  let extra = if state.active.is_some() {
    row_height(false, true) - pitch
  } else {
    0.0
  };
  let visible = (((inner - extra) / pitch).floor() as usize).max(1);
  let first = first_line(lyrics.lines.len(), visible, state.active);
  // Lines are added as long as they fit (tolerance: rounding of screen sizes).
  let mut used = 0.0;
  let mut rows: Vec<Element<'a, Message>> = Vec::new();
  for (index, entry) in lyrics.lines.iter().enumerate().skip(first) {
    let active = state.active == Some(index);
    let gap = entry.is_gap;
    let height = row_height(gap, active);
    if !rows.is_empty() && used + height > inner + 0.5 {
      break;
    }
    used += height;
    let body: Element<'a, Message> = if gap {
      // `.lyric-gap-box` has no rule in Riff: the line shrinks to its `padding`.
      space().width(Fill).height(0).into()
    } else {
      line(app, roles, index, active)
    };
    let padded = container(body)
      .padding([compact::LINE_PADDING, 0.0])
      .width(Fill);
    rows.push(
      mouse_area(padded)
        .on_press(Message::Lyrics(
          crate::lyrics::update::LyricsMessage::LineClicked(index),
        ))
        .into(),
    );
  }
  container(column(rows).width(Fill))
    .padding([compact::LYRICS_PADDING, 0.0])
    .width(Fill)
    .height(Fill)
    .clip(true)
    .into()
}

/// Color of a word: opacity of its line, then of the word within the active line.
fn word_color(
  (roles, immersive): (Roles, bool),
  state: Option<WordState>,
  active: bool,
  paren: bool,
  look: LineLook,
) -> Color {
  let (color, opacity) = match state {
    Some(WordState::Past) => (roles.on_surface, 1.0),
    Some(WordState::Active) => (roles.primary, 1.0),
    // As the line lights up, its words go from their opacity as the next line to that one. Over a cover, the accent
    // is too close to a bright one: they keep the color they had.
    Some(WordState::Future) => {
      let color = if immersive {
        roles.on_surface
      } else {
        roles.primary
      };
      (color, look.unsung.max(compact::WORD_OPACITY))
    }
    None if active => (roles.primary, 1.0),
    None => (roles.on_surface, 1.0),
  };
  // `.mini-lyric-line .lyric-paren`: opacity 0.55, except the active word. The next line keeps its own readable.
  let paren_opacity = if paren && !matches!(state, Some(WordState::Active)) {
    let lift = if active { 0.0 } else { look.lift };
    0.55 + 0.45 * lift
  } else {
    1.0
  };
  alpha(color, look.opacity * opacity * paren_opacity)
}

/// Une ligne de paroles : `.mini-lyric-line`, ses mots en `span` (`renderMiniLyrics`).
fn line<'a>(app: &'a App, roles: Roles, index: usize, active: bool) -> Element<'a, Message> {
  let state = &app.lyrics;
  let layout = &state.layout.lines[index];
  let size = if active {
    compact::LINE_SIZE_ACTIVE
  } else {
    compact::LINE_SIZE
  };
  let font = Font {
    weight: if active {
      iced::font::Weight::Bold
    } else {
      iced::font::Weight::Medium
    },
    ..fonts::UI
  };
  // Opacity of the whole line, then that of each word of the active line.
  let look = app.flat_look(index, compact::LINE_OPACITY);
  let base = look.opacity;
  let states = if active && state.word_mode {
    state.word_states(index)
  } else {
    Vec::new()
  };
  let mut spans: Vec<Span<'a, (), Font>> = Vec::with_capacity(layout.words.len() * 2);
  for (position, word) in layout.words.iter().enumerate() {
    let word_state = states.get(position).copied();
    // `.mini-lyric-line .lyric-paren`: 0.68 em.
    let paren = word.paren;
    if position > 0 {
      spans.push(Span::new(" ").color(alpha(
        if active {
          roles.primary
        } else {
          roles.on_surface
        },
        base,
      )));
    }
    let word_size = if paren {
      size * compact::PAREN_SCALE
    } else {
      size
    };
    spans.push(
      Span::new(word.text.as_str())
        .size(word_size)
        .color(word_color(
          (roles, app.immersive_active()),
          word_state,
          active,
          paren,
          look,
        )),
    );
  }
  rich_text(spans)
    .size(size)
    .font(font)
    .line_height(LineHeight::Relative(compact::LINE_HEIGHT))
    .width(Fill)
    .align_x(Horizontal::Center)
    .into()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::screens::lyrics::tests::{contrast, over, themed, white_cover};
  use crate::settings::ThemeMode;

  #[test]
  fn the_next_line_reads_at_3_to_1_in_the_compact_window() {
    for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Immersive] {
      let app = themed(mode);
      let roles = Roles::of(&app);
      let immersive = app.immersive_active();
      let background = if immersive {
        let veil = (app.immersive_panel_alpha() * 0.75).min(0.85);
        over(alpha(roles.panel, veil), white_cover(&app))
      } else {
        roles.panel
      };
      let next = app.flat_look(1, compact::LINE_OPACITY);
      for paren in [false, true] {
        let ratio = contrast(
          word_color((roles, immersive), None, false, paren, next),
          background,
        );
        assert!(ratio >= 3.0, "{mode:?} paren {paren}: {ratio}");
      }
      {
        let active = app.flat_look(0, compact::LINE_OPACITY);
        let coming = word_color(
          (roles, immersive),
          Some(WordState::Future),
          true,
          false,
          active,
        );
        let ratio = contrast(coming, background);
        assert!(ratio >= 3.0, "{mode:?} still to sing: {ratio}");
      }
      let other = app.flat_look(2, compact::LINE_OPACITY);
      assert_eq!(
        other.opacity,
        compact::LINE_OPACITY,
        "the fade of the others"
      );
    }
  }

  #[test]
  fn the_active_line_stays_in_the_middle_of_the_visible_lines() {
    assert_eq!(first_line(20, 7, None), 0);
    assert_eq!(first_line(20, 7, Some(1)), 0);
    assert_eq!(first_line(20, 7, Some(10)), 7);
    assert_eq!(first_line(20, 7, Some(19)), 13);
    assert_eq!(first_line(3, 7, Some(2)), 0);
  }

  #[test]
  fn the_metrics_match_the_measured_windows() {
    // `ui-reference/screens/17a`: 380x160 -> vmin 1.693; cover 48 CSS px (45.36), controls 32, playback 40.
    let small = compact::Metrics::of(380.0, 160.0);
    assert!((small.cover - tokens::css(48.0)).abs() < 1e-3);
    assert!((small.control - tokens::css(32.0)).abs() < 1e-3);
    assert!((small.play - tokens::css(40.0)).abs() < 1e-3);
    assert!((small.pad_x - tokens::css(12.0)).abs() < 1e-3);
    // `17b`: 380x360 -> vmin 3.81; cover 24 vmin = 91.4 CSS px, controls 32.4, playback 41.9, title 13.7.
    let tall = compact::Metrics::of(380.0, 360.0);
    assert!((tall.cover - tokens::css(91.43)).abs() < 0.1);
    assert!((tall.control - tokens::css(32.38)).abs() < 0.1);
    assert!((tall.play - tokens::css(41.9)).abs() < 0.1);
    assert!((tall.title - tokens::css(13.71)).abs() < 0.1);
  }

  #[test]
  fn the_lyrics_button_resizes_the_compact_window_like_riff() {
    use crate::window::{MINI_LYRICS_MIN, MINI_PLAIN_MIN};
    let mut window = crate::window::WindowTracker::default();
    assert!(
      window.toggle_mini_lyrics().is_none(),
      "outside compact mode"
    );
    assert!(window.enter_mini());
    window.resized(MINI_SIZE);
    let (min, size) = window.toggle_mini_lyrics().expect("mode compact");
    assert_eq!(
      (min, size.width, size.height),
      (MINI_LYRICS_MIN, 380.0, 360.0)
    );
    window.resized(size);
    let (min, size) = window.toggle_mini_lyrics().expect("mode compact");
    assert_eq!((min, size.height), (MINI_PLAIN_MIN, 160.0));
  }
}
