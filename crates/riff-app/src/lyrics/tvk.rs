//! Full-screen lyrics customization (`#tvk-panel`): font, weight, line animation.

use super::layout::target_scroll;
use super::scroll::{Easing, transition_duration};
use super::state::LyricsState;
use crate::app::{App, Effect};
use crate::theme::fonts;
use crate::theme::tokens::ZOOM;
use crate::theme::tokens::karaoke::POP_CURVE;
use crate::theme::tokens::lyrics;
use crate::visuals::settings::{TvkAlign, TvkAnim, TvkStyle};
use crate::visuals::state::bezier_ease;
use iced::font::{Family, Weight};
use iced::{Font, Size};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Riff's lyrics font in the application (`lyric_font`), always offered: `TVK_FONTS.default` is `inherit`,
/// so `--font-family`, Google Sans.
pub const DEFAULT_FAMILY: &str = fonts::UI_FAMILY;
/// `translateY(24px)` de l'animation `slide`.
const SLIDE_OFFSET: f32 = 24.0;
/// `@keyframes tvk-pop` : 1, 1,08, 1.
const POP_SCALE: f32 = 1.08;
/// `transform: scale(0.92)` of the inactive lines of the `smooth` animation.
const SMOOTH_SCALE: f32 = 0.92;
/// `clamp(260px, 48vh, 560px)` of the cover in cover mode.
const COVER_MIN: f32 = 260.0;
const COVER_MAX: f32 = 560.0;
/// `.tv-karaoke-layout` : `padding: 40px` en haut et en bas.
const LAYOUT_PADDING_Y: f32 = 40.0;
/// `.lyrics-container` : `gap: 16px`.
const CONTAINER_GAP: f32 = 16.0;
/// `setTimeout(..., 3000)` de `resetTvIdleTimer`.
pub const IDLE_DELAY: Duration = Duration::from_secs(3);
/// Delay before the panel closes once the pointer has left it.
pub const PANEL_GRACE: Duration = Duration::from_millis(500);

/// Choices of the "Font" list. Riff's CSS stacks have no equivalent: each choice has its candidate families,
/// the first installed one is used, as in a CSS stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TvkFont {
  Default,
  SfPro,
  Serif,
  Rounded,
  Mono,
  Condensed,
}

impl TvkFont {
  pub const ALL: [Self; 6] = [
    Self::Default,
    Self::SfPro,
    Self::Serif,
    Self::Rounded,
    Self::Mono,
    Self::Condensed,
  ];

  /// Text shown in the panel.
  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::Default => "Default",
      Self::SfPro => "SF Pro",
      Self::Serif => "Serif",
      Self::Rounded => "Rounded",
      Self::Mono => "Mono",
      Self::Condensed => "Condensed",
    }
  }

  /// Value written to `riff_tvk`.
  #[must_use]
  pub const fn stored(self) -> &'static str {
    match self {
      Self::Default => "inherit",
      Self::SfPro => {
        "-apple-system, BlinkMacSystemFont, \"SF Pro Display\", \"SF Pro Text\", \"Helvetica Neue\", sans-serif"
      }
      Self::Serif => "Georgia, 'Times New Roman', serif",
      Self::Rounded => "ui-rounded, 'Nunito', system-ui, sans-serif",
      Self::Mono => "ui-monospace, 'JetBrains Mono', monospace",
      Self::Condensed => "'Arial Narrow', 'Roboto Condensed', sans-serif",
    }
  }

  /// CSS stack families a Windows machine may have. `ui-rounded`, `-apple-system` and `system-ui` do not exist
  /// here; `monospace` is Consolas in Chrome on Windows (inferred, not verified).
  const fn candidates(self) -> &'static [&'static str] {
    match self {
      Self::Default => &[DEFAULT_FAMILY],
      Self::SfPro => &["SF Pro Display", "SF Pro Text", "Helvetica Neue"],
      Self::Serif => &["Georgia", "Times New Roman"],
      Self::Rounded => &["Nunito"],
      Self::Mono => &["JetBrains Mono", "Consolas"],
      Self::Condensed => &["Arial Narrow", "Roboto Condensed"],
    }
  }

  /// `TVK_FONTS`: short aliases and exact stacks. An unknown value is shown with the default font.
  #[must_use]
  pub fn from_stored(value: &str) -> Self {
    Self::ALL
      .into_iter()
      .find(|font| {
        font.stored() == value
          || match font {
            Self::Default => value == "default" || value == "inherit",
            Self::SfPro => value == "sf" || value == "SF Pro",
            Self::Serif => value == "serif",
            Self::Rounded => value == "rounded",
            Self::Mono => value == "mono",
            Self::Condensed => value == "condensed",
          }
      })
      .unwrap_or(Self::Default)
  }
}

/// Font choices with an installed family, with the family kept. "Default" is always offered.
#[must_use]
pub fn available_fonts(installed: &dyn Fn(&str) -> bool) -> Vec<(TvkFont, &'static str)> {
  TvkFont::ALL
    .into_iter()
    .filter_map(|font| match font {
      TvkFont::Default => Some((font, DEFAULT_FAMILY)),
      _ => font
        .candidates()
        .iter()
        .copied()
        .find(|name| installed(name))
        .map(|name| (font, name)),
    })
    .collect()
}

/// Family of a choice, or the default one if it is not in the list.
#[must_use]
pub fn family_in(list: &[(TvkFont, &'static str)], font: TvkFont) -> &'static str {
  list
    .iter()
    .find(|(listed, _)| *listed == font)
    .map_or(DEFAULT_FAMILY, |(_, family)| family)
}

/// Fonts offered on this machine, read once from iced's font database (the one rendering queries).
/// The first call happens in `relayout`, never in `view`.
#[must_use]
pub fn fonts() -> &'static [(TvkFont, &'static str)] {
  static LIST: OnceLock<Vec<(TvkFont, &'static str)>> = OnceLock::new();
  LIST.get_or_init(|| {
    let Ok(mut system) = iced::advanced::graphics::text::font_system().write() else {
      return available_fonts(&|name| name == DEFAULT_FAMILY);
    };
    let database = system.raw().db();
    available_fonts(&|name| {
      database
        .faces()
        .any(|face| face.families.iter().any(|(family, _)| family == name))
    })
  })
}

/// iced's nine weights: the CSS rounded to the nearest hundred.
#[must_use]
pub fn weight_of(css: u32) -> Weight {
  match (css.clamp(100, 900) + 50) / 100 {
    1 => Weight::Thin,
    2 => Weight::ExtraLight,
    3 => Weight::Light,
    4 => Weight::Normal,
    5 => Weight::Medium,
    6 => Weight::Semibold,
    7 => Weight::Bold,
    8 => Weight::ExtraBold,
    _ => Weight::Black,
  }
}

/// Family of a choice: the default one is the interface font (generic sans-serif, which follows the `Interface font`
/// setting), the others a named family.
#[must_use]
fn family_of(list: &[(TvkFont, &'static str)], font: TvkFont) -> Family {
  match family_in(list, font) {
    DEFAULT_FAMILY => Family::SansSerif,
    name => Family::Name(name),
  }
}

/// Line font: chosen family (or the interface font) and weight.
#[must_use]
pub fn face(style: &TvkStyle) -> Font {
  Font {
    family: family_of(fonts(), TvkFont::from_stored(&style.font)),
    weight: weight_of(style.weight),
    ..Font::DEFAULT
  }
}

/// `applyTvk` values brought back within the slider bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
  /// `--tvk-scale`.
  pub scale: f32,
  /// `--tvk-gap`: space between two lines.
  pub gap: f32,
  /// `--tvk-speed`.
  pub speed: Duration,
}

#[must_use]
pub fn metrics(style: &TvkStyle) -> Metrics {
  let style = style.bounded();
  Metrics {
    scale: style.size as f32 / 100.0,
    gap: style.gap as f32,
    speed: Duration::from_millis(u64::from(style.speed)),
  }
}

/// Space between two lines: `margin: var(--tvk-gap) 0` of each line (without margin collapsing in a
/// flex column) and `gap: 16px` of the container, in screen pixels.
#[must_use]
pub fn line_spacing(style: &TvkStyle) -> f32 {
  (2.0 * metrics(style).gap + CONTAINER_GAP) * ZOOM
}

/// Side of the cover in cover mode for a window of this height.
#[must_use]
pub fn cover_side(window_height: f32) -> f32 {
  (window_height / ZOOM * 0.48).clamp(COVER_MIN, COVER_MAX) * ZOOM
}

/// Side of the cover without lyrics (`.tv-nolyrics .tv-cover`): `clamp(220px, 36vh, 440px)`.
#[must_use]
pub fn nolyrics_cover_side(window_height: f32) -> f32 {
  (window_height / ZOOM * 0.36).clamp(220.0, 440.0) * ZOOM
}

/// Measures of `.tv-karaoke-layout` in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
  /// `padding: 40px clamp(32px, 6vw, 96px)` : marge horizontale.
  pub pad_x: f32,
  /// Vertical margin of the stage.
  pub pad_y: f32,
  /// `gap: clamp(32px, 5vw, 72px)`.
  pub gap: f32,
  /// `clamp(200px, 28vw, 420px)`: width of `.tv-side`, of the cover and of the track block.
  pub side: f32,
  /// Width of the lyrics area (`.tv-karaoke-content`).
  pub content: f32,
  /// `.lyric-line`: `max-width: 900px` in a container with `padding-inline: 8vw`.
  pub line: f32,
  /// Space above the lyrics of a window too narrow for them to pass beside the buttons of the corner.
  pub under_corner: f32,
}

/// Width and bottom of the buttons of the top right corner, margins included, in CSS pixels.
const CORNER: (f32, f32) = (28.0 + 3.0 * 44.0 + 2.0 * 8.0, 28.0 + 44.0 + 8.0);

#[must_use]
pub fn geometry(window: Size) -> Geometry {
  let width = window.width / ZOOM;
  let pad_x = (width * 0.06).clamp(32.0, 96.0);
  let gap = (width * 0.05).clamp(32.0, 72.0);
  let side = (width * 0.28).clamp(200.0, 420.0);
  let content = (width - 2.0 * pad_x - side - gap).max(0.0);
  let line = (content - 2.0 * width * 0.08).clamp(0.0, 900.0);
  let beside = pad_x + (content - line) / 2.0;
  let under_corner = if beside < CORNER.0 {
    CORNER.1 - LAYOUT_PADDING_Y
  } else {
    0.0
  };
  Geometry {
    pad_x: pad_x * ZOOM,
    pad_y: LAYOUT_PADDING_Y * ZOOM,
    gap: gap * ZOOM,
    side: side * ZOOM,
    content: content * ZOOM,
    line: line * ZOOM,
    under_corner: under_corner * ZOOM,
  }
}

/// Panel sliders, with the bounds and step of Riff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TvkSlider {
  Size,
  Weight,
  Gap,
  Speed,
  /// Not of the text: how much lowering the vocals takes.
  Vocals,
}

impl TvkSlider {
  pub const ALL: [Self; 5] = [
    Self::Size,
    Self::Weight,
    Self::Gap,
    Self::Speed,
    Self::Vocals,
  ];

  #[must_use]
  pub const fn label(self) -> &'static str {
    match self {
      Self::Size => "Size",
      Self::Weight => "Weight",
      Self::Gap => "Line spacing",
      Self::Speed => "Animation speed",
      Self::Vocals => "Vocal removal",
    }
  }

  #[must_use]
  pub const fn range(self) -> (i32, i32) {
    let (low, high) = match self {
      Self::Size => TvkStyle::SIZE,
      Self::Weight => TvkStyle::WEIGHT,
      Self::Gap => TvkStyle::GAP,
      Self::Speed => TvkStyle::SPEED,
      Self::Vocals => TvkStyle::VOCALS,
    };
    (low as i32, high as i32)
  }

  #[must_use]
  pub const fn step(self) -> i32 {
    match self {
      Self::Size => 5,
      Self::Weight => 100,
      Self::Gap => 1,
      Self::Speed => 25,
      Self::Vocals => 5,
    }
  }

  #[must_use]
  pub fn format(self, value: i32) -> String {
    match self {
      Self::Size | Self::Vocals => format!("{value}%"),
      Self::Weight => value.to_string(),
      Self::Gap => format!("{value}px"),
      Self::Speed => format!("{value}ms"),
    }
  }

  /// Displayed value: the one from the style, brought back within the bounds.
  #[must_use]
  pub fn value(self, style: &TvkStyle) -> i32 {
    let (low, high) = self.range();
    let raw = match self {
      Self::Size => style.size,
      Self::Weight => style.weight,
      Self::Gap => style.gap,
      Self::Speed => style.speed,
      Self::Vocals => style.vocals,
    };
    i32::try_from(raw).unwrap_or(i32::MAX).clamp(low, high)
  }

  fn set(self, style: &mut TvkStyle, value: i32) {
    let (low, high) = self.range();
    let value = value.clamp(low, high) as u32;
    match self {
      Self::Size => style.size = value,
      Self::Weight => style.weight = value,
      Self::Gap => style.gap = value,
      Self::Speed => style.speed = value,
      Self::Vocals => style.vocals = value,
    }
  }
}

/// Panel messages. Visualizer with lyrics, opacity, blur and connected wave go through `VisualMessage`.
#[derive(Debug, Clone)]
pub enum TvkMessage {
  TogglePanel,
  /// `openTvkPanel` et `closeTvkPanel`.
  SetPanel(bool),
  /// Pointer left the top hover zone.
  ZoneExit,
  /// Pointer entered or left the panel.
  PanelHover(bool),
  /// Grace delay of this generation elapsed: close the panel if the pointer is still away.
  PanelGrace(u64),
  /// A dropdown of the panel opened or closed: its menu overlay extends outside the panel.
  Dropdown(bool),
  /// Press on the view, outside the panel (presses inside are captured by the panel).
  ClickOutside,
  /// Mouvement de souris : `resetTvIdleTimer`.
  Activity,
  /// One second more: after 3 s without movement, the view goes idle, unless the panel is open.
  IdleCheck,
  Font(TvkFont),
  Align(TvkAlign),
  Anim(TvkAnim),
  /// Applied at each step; the write follows on release (`SettingsMessage::CommitInt`).
  Slider(TvkSlider, i32),
  /// `riff_tvk_visualizer`.
  Visualizer(bool),
  ToggleCoverMode,
  /// Lower the vocals, or restore them.
  ToggleVocals,
  Reset,
}

/// Active line change in progress. It exists only for `speed` ms: it is what requests the frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineTransition {
  /// The line that was active.
  pub prev: Option<usize>,
  pub started: Instant,
  pub duration: Duration,
}

impl LineTransition {
  /// Raw progress from 0 to 1 at the instant `now` of `App`'s clock.
  #[must_use]
  pub fn progress_at(&self, now: Instant) -> f32 {
    if crate::motion::Gate::REDUCED.instant() {
      return 1.0;
    }
    (now.saturating_duration_since(self.started).as_secs_f32() / self.duration.as_secs_f32())
      .min(1.0)
  }
}

/// Place of a line relative to the active one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineRole {
  Idle,
  /// The one to sing next.
  Next,
  Active,
}

/// Look of a line: `opacity` and `transform` of the `.tv-karaoke[data-tvk-anim] .lyric-line` rules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineLook {
  pub opacity: f32,
  /// 0: the words and parentheses of an inactive line are dimmed further; 1: they are not.
  pub lift: f32,
  /// Factor of the letters not sung yet.
  pub unsung: f32,
  /// Downward offset, in pixels.
  pub offset: f32,
  /// Text size factor.
  pub scale: f32,
}

/// Opacity of an inactive line.
#[must_use]
pub const fn inactive_opacity(anim: TvkAnim) -> f32 {
  match anim {
    TvkAnim::Smooth => 0.45,
    TvkAnim::Slide => 0.35,
    TvkAnim::Fade => 0.3,
    TvkAnim::Pop | TvkAnim::None => 0.5,
  }
}

/// Opacity, lift and unsung factor of a line in `role`, `idle` being the opacity of an inactive one. `leaving`: the
/// state a transition starts from, where the active line has been sung to its end.
fn shade(role: LineRole, idle: f32, leaving: bool) -> [f32; 3] {
  match role {
    LineRole::Idle => [idle, 0.0, lyrics::UNSUNG_ALPHA],
    LineRole::Next => [lyrics::NEXT_OPACITY, 1.0, 1.0],
    LineRole::Active if leaving => [1.0, 1.0, 1.0],
    LineRole::Active => [1.0, 1.0, lyrics::NEXT_OPACITY],
  }
}

/// Look of a line that goes `from` a role `to` another, `eased` being 1 at rest: no offset, no scale.
#[must_use]
pub fn line_shade(from: LineRole, to: LineRole, idle: f32, eased: f32) -> LineLook {
  let (old, new) = (shade(from, idle, true), shade(to, idle, false));
  let [opacity, lift, unsung] = std::array::from_fn(|at| {
    if eased >= 1.0 {
      new[at]
    } else {
      old[at] + (new[at] - old[at]) * eased
    }
  });
  LineLook {
    opacity,
    lift,
    unsung,
    offset: 0.0,
    scale: 1.0,
  }
}

/// `@keyframes tvk-pop` (`scale(1)`, `scale(1.08)` at 50 %, `scale(1)`): the `cubic-bezier(.2,0,0,1)` curve of `animation` applies to
/// each segment between keyframes, not to the whole. `progress`: raw progress, from 0 to 1.
fn pop_scale(progress: f32) -> f32 {
  let (from, to, local) = if progress < 0.5 {
    (1.0, POP_SCALE, progress * 2.0)
  } else {
    (POP_SCALE, 1.0, progress * 2.0 - 1.0)
  };
  from + (to - from) * bezier_ease(POP_CURVE, local)
}

/// Look of a line. `progress` is the raw progress of the transition in progress, `None` at rest.
#[must_use]
pub fn line_look(
  anim: TvkAnim,
  easing: Easing,
  (from, to): (LineRole, LineRole),
  progress: Option<f32>,
) -> LineLook {
  let progress = progress.map(|value| value.clamp(0.0, 1.0));
  let eased = progress.map_or(1.0, |value| easing.apply(value));
  let on = |role| f32::from(u8::from(role == LineRole::Active));
  let active = on(from) + (on(to) - on(from)) * eased;
  let mix = |inactive: f32, on: f32| inactive * (1.0 - active) + on * active;
  let scale = match (anim, to, progress) {
    (TvkAnim::Smooth, ..) => mix(SMOOTH_SCALE, 1.0),
    (TvkAnim::Pop, LineRole::Active, Some(progress)) => pop_scale(progress),
    _ => 1.0,
  };
  LineLook {
    offset: if anim == TvkAnim::Slide {
      SLIDE_OFFSET * (1.0 - active)
    } else {
      0.0
    },
    scale,
    ..line_shade(from, to, inactive_opacity(anim), eased)
  }
}

impl App {
  /// There are lyrics to show (`tv-nolyrics` absent). While those of a track are on their way, what was true of the
  /// previous one: the cover would otherwise go to the middle and come back.
  #[must_use]
  pub fn tvk_has_lyrics(&self) -> bool {
    if self.lyrics.loading {
      self.lyrics.had_lines
    } else {
      self.lyrics.has_lines()
    }
  }

  /// The full-screen view is drawn: open, or fading out (`tvk-out`, the screen stays shown until removal at 320 ms).
  #[must_use]
  pub fn tvk_shown(&self) -> bool {
    self.lyrics.tvk_open || self.lyrics.tvk_motion.leaving(self.now)
  }

  /// Side of the largest cover the view may show for this track, on the screen pixels: its lyrics may come after the cover.
  #[must_use]
  pub fn tvk_cover_size(&self) -> u32 {
    let window = self.window.size.unwrap_or(crate::app::DEFAULT_WINDOW);
    let side = if self.tvk_lyrics_shown() {
      geometry(window)
        .side
        .max(nolyrics_cover_side(window.height))
    } else {
      cover_side(window.height)
    };
    crate::images::full_size(side * self.pixel_scale())
  }

  /// The view has gone (end of the fade, or instant): its large cover is freed, except what another view still wants.
  pub(crate) fn tvk_settled(&mut self, now: Instant) {
    if !self.lyrics.tvk_release || self.lyrics.tvk_open || self.lyrics.tvk_motion.leaving(now) {
      return;
    }
    self.lyrics.tvk_release = false;
    let keep = self.wanted_images();
    self.images.release_full(&keep);
  }

  /// The bars of the full-screen view: always with lyrics, `riff_tvk_visualizer` without.
  #[must_use]
  pub fn tvk_visualizer_shown(&self) -> bool {
    let visual = &self.settings.visual;
    self.lyrics.tvk_open && (self.tvk_has_lyrics() || visual.tvk_visualizer)
  }

  /// Lyrics are shown: the cover mode hides them.
  #[must_use]
  pub fn tvk_lyrics_shown(&self) -> bool {
    !self.settings.visual.tvk_cover_mode
  }

  /// Roles of line `index` where the running transition starts and ends: the same twice at rest.
  fn line_roles(&self, index: usize) -> (LineRole, LineRole) {
    let state = &self.lyrics;
    let role = |active: Option<usize>| {
      if active == Some(index) {
        LineRole::Active
      } else if state
        .lyrics
        .as_ref()
        .is_some_and(|lyrics| lyrics.next_line(active) == Some(index))
      {
        LineRole::Next
      } else {
        LineRole::Idle
      }
    };
    let to = role(state.active);
    let from = state
      .transition
      .map_or(to, |transition| role(transition.prev));
    (from, to)
  }

  /// Look of line `index` in the full-screen view.
  #[must_use]
  pub fn tvk_look(&self, index: usize) -> LineLook {
    let visual = &self.settings.visual;
    let state = &self.lyrics;
    let anim = visual.tvk.anim;
    // `smooth` and `slide` follow `--lyric-ease`; `fade` and `pop` have their own curve, approximated by a fast ease-out.
    let easing = match anim {
      TvkAnim::Smooth | TvkAnim::Slide => Easing::from_key(&visual.lyrics_ease),
      _ => Easing::Out,
    };
    line_look(
      anim,
      easing,
      self.line_roles(index),
      state
        .transition
        .map(|transition| transition.progress_at(self.now)),
    )
  }

  /// Look of a line of the right panel: `transition: opacity var(--lyric-duration) var(--lyric-ease)` of
  /// `.lyric-line`, on the curve and duration of `riff_lyrics_ease`.
  #[must_use]
  pub fn panel_look(&self, index: usize) -> LineLook {
    self.flat_look(index, lyrics::LINE_OPACITY)
  }

  /// Look of a line without offset nor scale (panel, compact window), `idle` being the opacity of an inactive one.
  #[must_use]
  pub fn flat_look(&self, index: usize, idle: f32) -> LineLook {
    let easing = Easing::from_key(&self.settings.visual.lyrics_ease);
    let eased = self.lyrics.transition.map_or(1.0, |transition| {
      easing.apply_css(transition.progress_at(self.now).clamp(0.0, 1.0))
    });
    let (from, to) = self.line_roles(index);
    line_shade(from, to, idle, eased)
  }

  /// Transition of a line that becomes active. Full screen: `none` animates nothing, the duration is `--tvk-speed`. Right panel: duration
  /// `--lyric-duration`. Mini lyrics have their own rules, with no transition here.
  pub(crate) fn line_transition(&self, prev: Option<usize>, at: Instant) -> Option<LineTransition> {
    let visual = &self.settings.visual;
    let duration = if self.lyrics.tvk_open {
      (visual.tvk.anim != TvkAnim::None).then(|| metrics(&visual.tvk).speed)
    } else {
      (self.panel_visible() || (self.compact_layout() && self.window.mini_lyrics))
        .then(|| transition_duration(Easing::from_key(&visual.lyrics_ease)))
    }?;
    Some(LineTransition {
      prev,
      started: at,
      duration,
    })
  }

  /// A finished transition is removed: it no longer requests a frame.
  pub(crate) fn line_advance(&mut self, at: Instant) {
    if self
      .lyrics
      .transition
      .is_some_and(|transition| transition.progress_at(at) >= 1.0)
    {
      self.lyrics.transition = None;
    }
  }

  /// Recomputes the layout, keeping the active line and recentering it, without a new transition.
  fn relayout_in_place(&mut self) -> Vec<Effect> {
    let active = self.lyrics.active;
    self.relayout();
    let Some(index) = active else {
      return Vec::new();
    };
    let state = &mut self.lyrics;
    let Some(line) = state.layout.boxes.get(index).copied() else {
      return Vec::new();
    };
    let target = target_scroll(line, state.viewport);
    state.active = Some(index);
    state.offset = target;
    state.last_set_offset = target;
    vec![Effect::LyricsScroll(target)]
  }

  /// `.open` set or removed on `#tvk-panel` (`openTvkPanel`, `closeTvkPanel`): no effect if the panel is already
  /// in this state. In the app, the transition starts from the real instant (`now` is dated from the last frame).
  pub(crate) fn set_tvk_panel(&mut self, open: bool) {
    if self.lyrics.tvk_panel == open {
      return;
    }
    if self.lyrics.panel_motion.enabled {
      self.now = std::time::Instant::now();
    }
    self.lyrics.panel_motion.set_open(open, self.now);
    self.lyrics.tvk_panel = open;
    // The unmounted dropdown and panel report neither their close nor their exit.
    self.lyrics.tvk_dropdown = false;
    self.lyrics.tvk_panel_hover = false;
  }

  /// Open panel with the pointer on neither the panel nor the hover zone and no dropdown menu open.
  fn panel_abandoned(state: &LyricsState) -> bool {
    state.tvk_panel && !state.tvk_zone_hover && !state.tvk_panel_hover && !state.tvk_dropdown
  }

  /// Invalidates the pending grace delay, and starts a new one if the pointer is away from the panel. One-shot: nothing
  /// runs while the pointer stays put.
  fn schedule_panel_grace(&mut self) -> Vec<Effect> {
    let state = &mut self.lyrics;
    state.tvk_panel_generation += 1;
    if Self::panel_abandoned(state) {
      vec![Effect::TvkPanelGrace(
        state.tvk_panel_generation,
        PANEL_GRACE,
      )]
    } else {
      Vec::new()
    }
  }

  /// Share of the middle the engine takes while the vocals are lowered.
  pub(crate) fn vocal_cut_effect(&self) -> Effect {
    let percent = TvkSlider::Vocals.value(&self.settings.visual.tvk);
    Effect::AudioVocalCut(percent as f32 / 100.0)
  }

  /// `None` when they are not lowered: the engine only hears of changes.
  pub(crate) fn restore_vocals(&mut self) -> Option<Effect> {
    self
      .lyrics
      .vocals_lowered
      .take()
      .map(|_| Effect::AudioVocals(false))
  }

  fn toggle_vocals(&mut self) -> Option<Effect> {
    if let Some(restore) = self.restore_vocals() {
      return Some(restore);
    }
    self.lyrics.vocals_lowered = Some(Box::new(self.player.current.clone()?));
    Some(Effect::AudioVocals(true))
  }

  /// Customization panel messages.
  pub(crate) fn update_tvk(&mut self, message: TvkMessage) -> Vec<Effect> {
    let visual = &mut self.settings.visual;
    match message {
      TvkMessage::TogglePanel => {
        self.set_tvk_panel(!self.lyrics.tvk_panel);
        return Vec::new();
      }
      TvkMessage::SetPanel(open) => {
        self.set_tvk_panel(open);
        let state = &mut self.lyrics;
        state.tvk_panel_generation += 1;
        state.tvk_zone_hover = open;
        if open {
          state.tvk_idle = false;
        }
        return Vec::new();
      }
      TvkMessage::ZoneExit => {
        self.lyrics.tvk_zone_hover = false;
        return self.schedule_panel_grace();
      }
      TvkMessage::PanelHover(hovered) => {
        self.lyrics.tvk_panel_hover = hovered;
        return self.schedule_panel_grace();
      }
      TvkMessage::PanelGrace(generation) => {
        let state = &self.lyrics;
        if generation == state.tvk_panel_generation && Self::panel_abandoned(state) {
          self.set_tvk_panel(false);
        }
        return Vec::new();
      }
      TvkMessage::Dropdown(open) => {
        self.lyrics.tvk_dropdown = open;
        return Vec::new();
      }
      TvkMessage::ClickOutside => {
        self.set_tvk_panel(false);
        return Vec::new();
      }
      TvkMessage::Activity => {
        let state = &mut self.lyrics;
        state.tvk_idle = false;
        state.tvk_active = Some(Instant::now());
        return Vec::new();
      }
      TvkMessage::IdleCheck => {
        let state = &mut self.lyrics;
        let quiet = state.tvk_active.is_none_or(|at| at.elapsed() >= IDLE_DELAY);
        if state.tvk_open && !state.tvk_panel && quiet {
          state.tvk_idle = true;
        }
        return Vec::new();
      }
      TvkMessage::ToggleVocals => return self.toggle_vocals().into_iter().collect(),
      TvkMessage::Font(font) => {
        visual.tvk.font = font.stored().to_string();
        let mut effects = self.relayout_in_place();
        effects.extend(self.save_settings());
        return effects;
      }
      TvkMessage::Align(align) => visual.tvk.align = align,
      TvkMessage::Anim(anim) => {
        visual.tvk.anim = anim;
        self.lyrics.transition = None;
      }
      TvkMessage::Slider(slider, value) => {
        slider.set(&mut visual.tvk, value);
        return match slider {
          TvkSlider::Speed => Vec::new(),
          TvkSlider::Vocals => vec![self.vocal_cut_effect()],
          TvkSlider::Size | TvkSlider::Weight | TvkSlider::Gap => self.relayout_in_place(),
        };
      }
      TvkMessage::Visualizer(on) => visual.tvk_visualizer = on,
      TvkMessage::ToggleCoverMode => visual.tvk_cover_mode = !visual.tvk_cover_mode,
      // Reset restores the style and the visualizer. Not the cover mode. Unknown keys stay.
      TvkMessage::Reset => {
        visual.tvk = TvkStyle {
          extra: std::mem::take(&mut visual.tvk.extra),
          ..TvkStyle::default()
        };
        visual.tvk_visualizer = true;
        self.lyrics.transition = None;
        let mut effects = self.relayout_in_place();
        effects.push(self.vocal_cut_effect());
        effects.extend(self.save_settings());
        return effects;
      }
    }
    self.save_settings()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::app::Message;
  use crate::i18n::I18n;
  use crate::lyrics::model::Lyrics;
  use crate::lyrics::update::LyricsMessage;
  use crate::settings::NativeSettings;
  use crate::user_data::{Track, UserData};
  use crate::visuals::settings::{TvkAlign, TvkAnim, TvkStyle};
  use crate::visuals::viz::FREQ_BINS;
  use crate::window::PersistedWindowState;
  use iced::Size;
  use iced::font::Weight;
  use std::time::{Duration, Instant};

  /// Roles where a transition starts and ends.
  const IDLE: (LineRole, LineRole) = (LineRole::Idle, LineRole::Idle);
  const ACTIVE: (LineRole, LineRole) = (LineRole::Active, LineRole::Active);
  const ENTERING: (LineRole, LineRole) = (LineRole::Idle, LineRole::Active);
  const LEAVING: (LineRole, LineRole) = (LineRole::Active, LineRole::Idle);

  const SYNCED: &str = "[00:01.00]one\n[00:03.00]two\n[00:05.00]three\n[00:07.00]four";

  fn app() -> App {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
    .with_data(UserData::default());
    app.window.size = Some(Size::new(1280.0, 800.0));
    app.player.current = Some(Track {
      id: Some("a".into()),
      title: Some("Track".into()),
      platform: Some("ytmusic".into()),
      ..Track::default()
    });
    app
  }

  fn with_lyrics() -> App {
    let mut app = app();
    app.lyrics.lyrics = Some(Lyrics::parse(SYNCED, false));
    app.lyrics.tvk_open = true;
    app.relayout();
    app
  }

  fn send(app: &mut App, message: TvkMessage) -> Vec<Effect> {
    app.update(Message::Lyrics(LyricsMessage::Tvk(message)))
  }

  fn saved(effects: &[Effect]) -> bool {
    effects
      .iter()
      .any(|effect| matches!(effect, Effect::SaveSettings(_)))
  }

  fn tick(app: &mut App, at: Instant) {
    app.now = at;
    app.animation_tick(at, &[0; FREQ_BINS]);
  }

  /// A paused playback, positioned in the second line.
  fn paused_on_second_line(app: &mut App) {
    app.playback.is_playing = false;
    app.playback.position = Duration::from_secs_f64(3.5);
  }

  #[test]
  fn the_panel_opens_and_closes_and_the_karaoke_closes_it() {
    let mut app = with_lyrics();
    assert!(!app.lyrics.tvk_panel);
    send(&mut app, TvkMessage::TogglePanel);
    assert!(app.lyrics.tvk_panel);
    send(&mut app, TvkMessage::TogglePanel);
    assert!(!app.lyrics.tvk_panel);
    send(&mut app, TvkMessage::TogglePanel);
    app.update(Message::Lyrics(LyricsMessage::CloseTvk));
    assert!(!app.lyrics.tvk_panel && !app.lyrics.tvk_open);
  }

  #[test]
  fn the_panel_transitions_in_both_directions_and_asks_for_frames() {
    let mut app = with_lyrics();
    app.lyrics.panel_motion = crate::motion::TvkPanelMotion::launched();
    send(&mut app, TvkMessage::SetPanel(true));
    let opened = app.now;
    assert!(app.lyrics.tvk_panel);
    assert!(app.lyrics.panel_motion.pose(opened).is_some());
    assert!(app.layers_need_frames(), "ouverture en cours");
    // Repeated hover over the area restarts nothing.
    send(&mut app, TvkMessage::SetPanel(true));
    assert_eq!(app.now, opened);
    assert_eq!(
      app
        .lyrics
        .panel_motion
        .pose(opened + Duration::from_millis(380)),
      None
    );
    assert!(
      !app
        .lyrics
        .panel_motion
        .running(opened + Duration::from_millis(380))
    );
    // Panel left open for a second: closing starts from the full shape.
    app.lyrics.panel_motion = crate::motion::TvkPanelMotion::launched();
    app
      .lyrics
      .panel_motion
      .set_open(true, Instant::now() - Duration::from_secs(1));
    send(&mut app, TvkMessage::SetPanel(false));
    let closed = app.now;
    assert!(!app.lyrics.tvk_panel);
    assert!(
      app
        .lyrics
        .panel_motion
        .visible(false, closed + Duration::from_millis(379)),
      "`visibility` holds during closing"
    );
    assert!(
      !app
        .lyrics
        .panel_motion
        .visible(false, closed + Duration::from_millis(380))
    );
  }

  /// Generation of the grace delay requested by the effects, if any.
  fn grace_of(effects: &[Effect]) -> Option<u64> {
    effects.iter().find_map(|effect| match effect {
      Effect::TvkPanelGrace(generation, _) => Some(*generation),
      _ => None,
    })
  }

  fn open_panel(app: &mut App) {
    send(app, TvkMessage::SetPanel(true));
    send(app, TvkMessage::PanelHover(true));
    send(app, TvkMessage::ZoneExit);
  }

  #[test]
  fn leaving_the_panel_closes_it_after_the_grace_delay() {
    let mut app = with_lyrics();
    open_panel(&mut app);
    let effects = send(&mut app, TvkMessage::PanelHover(false));
    let generation = grace_of(&effects).expect("a delayed message is requested");
    assert!(app.lyrics.tvk_panel, "still open during the grace delay");
    send(&mut app, TvkMessage::PanelGrace(generation));
    assert!(!app.lyrics.tvk_panel);
  }

  #[test]
  fn coming_back_before_the_grace_delay_keeps_the_panel_open() {
    let mut app = with_lyrics();
    open_panel(&mut app);
    let generation = grace_of(&send(&mut app, TvkMessage::PanelHover(false))).unwrap();
    send(&mut app, TvkMessage::PanelHover(true));
    send(&mut app, TvkMessage::PanelGrace(generation));
    assert!(app.lyrics.tvk_panel);
  }

  #[test]
  fn a_stale_grace_message_is_ignored() {
    let mut app = with_lyrics();
    open_panel(&mut app);
    let stale = grace_of(&send(&mut app, TvkMessage::PanelHover(false))).unwrap();
    send(&mut app, TvkMessage::PanelHover(true));
    let current = grace_of(&send(&mut app, TvkMessage::PanelHover(false))).unwrap();
    assert_ne!(stale, current);
    send(&mut app, TvkMessage::PanelGrace(stale));
    assert!(app.lyrics.tvk_panel);
    send(&mut app, TvkMessage::PanelGrace(current));
    assert!(!app.lyrics.tvk_panel);
  }

  #[test]
  fn an_open_dropdown_keeps_the_panel_open() {
    let mut app = with_lyrics();
    open_panel(&mut app);
    send(&mut app, TvkMessage::Dropdown(true));
    // The menu overlay hides the cursor from the panel: an exit is reported.
    assert_eq!(
      grace_of(&send(&mut app, TvkMessage::PanelHover(false))),
      None
    );
    let generation = app.lyrics.tvk_panel_generation;
    send(&mut app, TvkMessage::PanelGrace(generation));
    assert!(app.lyrics.tvk_panel);
    // Closing the menu requests no delay: only a pointer exit does.
    assert_eq!(grace_of(&send(&mut app, TvkMessage::Dropdown(false))), None);
    assert!(app.lyrics.tvk_panel);
  }

  #[test]
  fn a_click_outside_closes_the_panel_and_a_click_inside_does_not() {
    let mut app = with_lyrics();
    open_panel(&mut app);
    // A click inside is captured by the panel: the surface never sees it.
    assert!(app.lyrics.tvk_panel);
    send(&mut app, TvkMessage::ClickOutside);
    assert!(!app.lyrics.tvk_panel);
    // Closed panel: nothing to do.
    send(&mut app, TvkMessage::ClickOutside);
    assert!(!app.lyrics.tvk_panel);
  }

  #[test]
  fn escape_closes_the_panel_before_the_karaoke() {
    let mut app = with_lyrics();
    send(&mut app, TvkMessage::TogglePanel);
    app.update(Message::Escape);
    assert!(!app.lyrics.tvk_panel && app.lyrics.tvk_open);
    app.update(Message::Escape);
    assert!(!app.lyrics.tvk_open);
  }

  #[test]
  fn the_sliders_keep_the_bounds_and_steps_of_riff() {
    let specs = [
      (TvkSlider::Size, (60, 160), 5, 100),
      (TvkSlider::Weight, (400, 900), 100, 700),
      (TvkSlider::Gap, (4, 40), 1, 16),
      (TvkSlider::Speed, (150, 900), 25, 900),
      (TvkSlider::Vocals, (30, 100), 5, 90),
    ];
    assert_eq!(TvkSlider::ALL.len(), specs.len());
    let mut app = with_lyrics();
    for (slider, range, step, default) in specs {
      assert_eq!((slider.range(), slider.step()), (range, step));
      assert_eq!(slider.value(&app.settings.visual.tvk), default);
      send(&mut app, TvkMessage::Slider(slider, i32::MIN));
      assert_eq!(slider.value(&app.settings.visual.tvk), range.0);
      send(&mut app, TvkMessage::Slider(slider, i32::MAX));
      assert_eq!(slider.value(&app.settings.visual.tvk), range.1);
    }
    assert_eq!(TvkSlider::Size.format(130), "130%");
    assert_eq!(TvkSlider::Weight.format(700), "700");
    assert_eq!(TvkSlider::Gap.format(16), "16px");
    assert_eq!(TvkSlider::Speed.format(900), "900ms");
  }

  #[test]
  fn the_vocal_removal_reaches_the_engine_at_each_change() {
    let cut = |effects: &[Effect]| {
      effects.iter().find_map(|effect| match effect {
        Effect::AudioVocalCut(cut) => Some(*cut),
        _ => None,
      })
    };
    let mut app = with_lyrics();
    assert_eq!(
      cut(&app.startup_sound()),
      None,
      "the engine has the default"
    );
    let layout = app.lyrics.layout.params;
    let effects = send(&mut app, TvkMessage::Slider(TvkSlider::Vocals, 45));
    assert_eq!(cut(&effects), Some(0.45));
    assert_eq!(app.lyrics.layout.params, layout);
    assert_eq!(cut(&app.startup_sound()), Some(0.45), "at launch");
    assert_eq!(cut(&app.replaced_sound()), Some(0.45));
    // A file written by hand.
    app.settings.visual.tvk.vocals = u32::MAX;
    assert_eq!(cut(&app.startup_sound()), Some(1.0));
    assert_eq!(cut(&send(&mut app, TvkMessage::Reset)), Some(0.9));
    assert_eq!(
      cut(&app.replaced_sound()),
      Some(0.9),
      "sent even by default"
    );
  }

  #[test]
  fn a_slider_applies_at_once_and_is_written_on_release() {
    let mut app = with_lyrics();
    let effects = send(&mut app, TvkMessage::Slider(TvkSlider::Size, 130));
    assert!(!saved(&effects));
    assert_eq!(app.settings.visual.tvk.size, 130);
    let released = app.update(Message::Settings(crate::prefs::SettingsMessage::CommitInt));
    let written = released.iter().find_map(|effect| match effect {
      Effect::SaveSettings(settings) => Some(settings.visual.tvk.size),
      _ => None,
    });
    assert_eq!(written, Some(130));
  }

  #[test]
  fn the_choices_are_written_at_once() {
    let mut app = with_lyrics();
    assert!(saved(&send(&mut app, TvkMessage::Align(TvkAlign::Right))));
    assert!(saved(&send(&mut app, TvkMessage::Anim(TvkAnim::Pop))));
    assert!(saved(&send(&mut app, TvkMessage::Font(TvkFont::Serif))));
    assert!(saved(&send(&mut app, TvkMessage::Visualizer(false))));
    assert!(saved(&send(&mut app, TvkMessage::ToggleCoverMode)));
    let visual = &app.settings.visual;
    assert_eq!(
      (visual.tvk.align, visual.tvk.anim),
      (TvkAlign::Right, TvkAnim::Pop)
    );
    assert_eq!(visual.tvk.font, TvkFont::Serif.stored());
    assert!(!visual.tvk_visualizer && visual.tvk_cover_mode);
  }

  #[test]
  fn reset_restores_the_values_of_riff_and_nothing_else() {
    let mut app = with_lyrics();
    let visual = &mut app.settings.visual;
    visual.tvk = TvkStyle {
      font: TvkFont::Mono.stored().to_string(),
      align: TvkAlign::Left,
      size: 150,
      weight: 400,
      gap: 30,
      anim: TvkAnim::None,
      speed: 200,
      vocals: 40,
      extra: serde_json::from_str(r#"{"future":1}"#).unwrap(),
    };
    visual.tvk_visualizer = false;
    visual.tvk_cover_mode = true;
    app.relayout();
    let effects = send(&mut app, TvkMessage::Reset);
    assert!(saved(&effects));
    let visual = &app.settings.visual;
    assert_eq!(
      TvkStyle {
        extra: serde_json::Map::new(),
        ..visual.tvk.clone()
      },
      TvkStyle::default()
    );
    assert!(visual.tvk.extra.contains_key("future"));
    assert!(visual.tvk_visualizer);
    assert!(visual.tvk_cover_mode, "not in cover mode");
    let params = app.lyrics.layout.params.expect("layout");
    assert_eq!(params.spacing, line_spacing(&TvkStyle::default()));
    assert_eq!(params.font, crate::lyrics::state::tvk_font(1280.0));
  }

  #[test]
  fn the_layout_follows_the_riff_clamps() {
    // 1920 screen px = 2031 CSS px: 6 vw = 122 so 96, 5 vw = 101 so 72, 28 vw = 569 so 420.
    let geo = geometry(Size::new(1920.0, 1080.0));
    assert!((geo.pad_x - 96.0 * ZOOM).abs() < 1e-3);
    assert!((geo.gap - 72.0 * ZOOM).abs() < 1e-3);
    assert!((geo.side - 420.0 * ZOOM).abs() < 1e-3);
    assert!((geo.pad_y - 40.0 * ZOOM).abs() < 1e-3);
    // Lyrics area 1347 CSS px, lines capped at 900.
    assert!((geo.content - (2031.7 - 192.0 - 420.0 - 72.0) * ZOOM).abs() < 1.0);
    assert!((geo.line - 900.0 * ZOOM).abs() < 1e-3);
    let narrow = geometry(Size::new(500.0, 800.0));
    assert!((narrow.side - 200.0 * ZOOM).abs() < 1e-3);
    assert!(narrow.line <= narrow.content);
  }

  #[test]
  fn the_line_spacing_adds_both_margins_and_the_container_gap() {
    let style = TvkStyle::default();
    assert!((line_spacing(&style) - 48.0 * ZOOM).abs() < 1e-3);
  }

  #[test]
  fn the_view_goes_idle_after_three_quiet_seconds_unless_the_panel_is_open() {
    let mut app = app();
    app.lyrics.lyrics = Some(Lyrics::parse(SYNCED, false));
    app.update_lyrics(LyricsMessage::OpenTvk);
    app.update_tvk(TvkMessage::IdleCheck);
    assert!(!app.lyrics.tvk_idle, "moins de 3 s");
    app.lyrics.tvk_active = Some(Instant::now() - IDLE_DELAY);
    app.lyrics.tvk_panel = true;
    app.update_tvk(TvkMessage::IdleCheck);
    assert!(!app.lyrics.tvk_idle, "panneau ouvert");
    app.lyrics.tvk_panel = false;
    app.update_tvk(TvkMessage::IdleCheck);
    assert!(app.lyrics.tvk_idle);
    app.update_tvk(TvkMessage::Activity);
    assert!(!app.lyrics.tvk_idle, "a movement wakes the view");
  }

  #[test]
  fn the_visualizer_always_shows_with_lyrics_and_follows_its_switch_without() {
    let mut app = with_lyrics();
    let cases = [
      // (lyrics, visualizer without lyrics, shown)
      (true, true, true),
      (true, false, true),
      (false, true, true),
      (false, false, false),
    ];
    for (lyrics, without, shown) in cases {
      app.lyrics.lyrics = lyrics.then(|| Lyrics::parse(SYNCED, false));
      app.settings.visual.tvk_visualizer = without;
      assert_eq!(
        app.tvk_visualizer_shown(),
        shown,
        "lyrics {lyrics}, without {without}"
      );
    }
    app.lyrics.tvk_open = false;
    app.settings.visual.tvk_visualizer = true;
    assert!(!app.tvk_visualizer_shown(), "view closed");
  }

  #[test]
  fn the_analyser_and_the_frames_follow_the_same_rule() {
    let mut app = with_lyrics();
    app.playback.is_playing = true;
    app.settings.visual.tvk_visualizer = false;
    assert!(app.visualizer_visible(), "lyrics present, bars on");
    app.lyrics.lyrics = None;
    assert!(!app.visualizer_visible(), "no lyrics, bars cut");
    app.settings.visual.tvk_visualizer = true;
    assert!(app.visualizer_visible(), "no lyrics, bars on");
  }

  #[test]
  fn the_cover_mode_hides_the_lyrics_and_centres_the_cover() {
    let mut app = with_lyrics();
    assert!(app.tvk_lyrics_shown());
    send(&mut app, TvkMessage::ToggleCoverMode);
    assert!(!app.tvk_lyrics_shown());
    send(&mut app, TvkMessage::ToggleCoverMode);
    assert!(app.tvk_lyrics_shown());
    assert!((cover_side(400.0) - 260.0 * ZOOM).abs() < 1e-3);
    assert!((cover_side(800.0) - 384.0).abs() < 1e-3);
    assert!((cover_side(2000.0) - 560.0 * ZOOM).abs() < 1e-3);
  }

  /// With lyrics, without them or in cover mode: the best image at the pixels drawn, freed with the view.
  #[test]
  fn the_view_asks_for_the_large_cover_while_it_is_shown() {
    use crate::images::{Decoded, FULL_SIZES, ImageKey};
    let mut app = with_lyrics();
    app.settings.side_panel = crate::ui::SidePanel::Closed;
    app.window.size = Some(Size::new(1920.0, 1080.0));
    let url = "https://exemple.org/p.jpg";
    app.player.current.as_mut().unwrap().thumbnail = Some(url.into());
    let large = |app: &App| -> Vec<u32> {
      app
        .wanted_images()
        .iter()
        .map(|key| key.size)
        .filter(|size| FULL_SIZES.contains(size))
        .collect()
    };
    assert_eq!(large(&app), [480]);
    app.settings.visual.tvk_cover_mode = true;
    assert_eq!(large(&app), [720]);
    app.window.scale = Some(1.5);
    assert_eq!(large(&app), [960]);
    let key = ImageKey::new(url, 960);
    let pixels = Decoded {
      width: 4,
      height: 4,
      rgba: vec![255; 64],
    };
    app.images.insert(key.clone(), pixels);
    app.update(Message::Lyrics(LyricsMessage::CloseTvk));
    assert!(large(&app).is_empty());
    assert!(app.images.get(&key).is_none(), "freed with the view");
  }

  /// A skip among tracks whose lyrics are not there yet: the cover stays where it is until the answer.
  #[test]
  fn the_cover_waits_for_the_answer_about_the_lyrics_before_it_moves() {
    let mut app = with_lyrics();
    let reply = |app: &mut App, body: Option<serde_json::Value>| {
      let token = app.lyrics.token;
      let body = body.ok_or_else(|| "offline".to_string());
      app.update(Message::Ui(crate::ui::UiMessage::Reply(
        crate::ui::ReplyTag::Lyrics { token },
        body,
      )));
    };
    let lines =
      || Some(serde_json::json!({ "success": true, "lyrics": "[00:01.00] One\n[00:09.00] Two" }));
    let skip = |app: &mut App| {
      app.player.token += 1;
      let _ = app.load_lyrics();
    };
    assert!(app.tvk_has_lyrics());
    for _ in 0..3 {
      skip(&mut app);
      assert!(
        !app.lyrics.has_lines() && app.tvk_has_lyrics(),
        "waiting, beside"
      );
    }
    reply(&mut app, lines());
    assert!(app.tvk_has_lyrics());
    skip(&mut app);
    reply(&mut app, None);
    assert!(!app.tvk_has_lyrics(), "no lyrics: in the middle");
    skip(&mut app);
    skip(&mut app);
    assert!(!app.tvk_has_lyrics(), "waiting, in the middle");
    reply(&mut app, lines());
    assert!(app.tvk_has_lyrics());
  }

  #[test]
  fn the_inactive_opacity_follows_the_animation() {
    let expected = [
      (TvkAnim::Smooth, 0.45),
      (TvkAnim::Slide, 0.35),
      (TvkAnim::Fade, 0.3),
      (TvkAnim::Pop, 0.5),
      (TvkAnim::None, 0.5),
    ];
    for (anim, opacity) in expected {
      let look = line_look(anim, Easing::Linear, IDLE, None);
      assert_eq!(look.opacity, opacity, "{anim:?}");
      assert_eq!(line_look(anim, Easing::Linear, ACTIVE, None).opacity, 1.0);
    }
  }

  #[test]
  fn a_slide_moves_the_inactive_line_down_by_24_pixels() {
    let rest = line_look(TvkAnim::Slide, Easing::Linear, IDLE, None);
    assert_eq!((rest.offset, rest.scale), (24.0, 1.0));
    assert_eq!(
      line_look(TvkAnim::Slide, Easing::Linear, ACTIVE, None).offset,
      0.0
    );
    for anim in [TvkAnim::Smooth, TvkAnim::Fade, TvkAnim::Pop, TvkAnim::None] {
      assert_eq!(line_look(anim, Easing::Linear, IDLE, None).offset, 0.0);
    }
  }

  #[test]
  fn a_transition_moves_both_lines_between_their_two_looks() {
    let entering = line_look(TvkAnim::Slide, Easing::Linear, ENTERING, Some(0.5));
    let leaving = line_look(TvkAnim::Slide, Easing::Linear, LEAVING, Some(0.5));
    // The incoming line starts from the inactive state; the other one returns to it.
    assert!((entering.opacity - 0.675).abs() < 1e-6 && (entering.offset - 12.0).abs() < 1e-6);
    assert!((leaving.opacity - 0.675).abs() < 1e-6 && (leaving.offset - 12.0).abs() < 1e-6);
    let start = line_look(TvkAnim::Slide, Easing::Linear, ENTERING, Some(0.0));
    assert_eq!((start.opacity, start.offset), (0.35, 24.0));
    let end = line_look(TvkAnim::Slide, Easing::Linear, ENTERING, Some(1.0));
    assert_eq!((end.opacity, end.offset), (1.0, 0.0));
  }

  #[test]
  fn the_popping_line_grows_then_comes_back() {
    let scale = |progress| line_look(TvkAnim::Pop, Easing::Linear, ENTERING, Some(progress)).scale;
    assert_eq!(scale(0.0), 1.0);
    assert!((scale(0.5) - 1.08).abs() < 1e-6);
    assert_eq!(scale(1.0), 1.0);
    // The `cubic-bezier(.2,0,0,1)` curve applies to each segment: at 25 % of the duration, the line has already done more than half
    // of the rise (a linear triangle would give 1.04), and at 75 % it has already come back down by the same share.
    let eased = bezier_ease(POP_CURVE, 0.5);
    assert!(eased > 0.8, "{eased}");
    assert!((scale(0.25) - (1.0 + 0.08 * eased)).abs() < 1e-6);
    assert!((scale(0.75) - (1.08 - 0.08 * eased)).abs() < 1e-6);
    assert_eq!(
      line_look(TvkAnim::Pop, Easing::Linear, ACTIVE, None).scale,
      1.0
    );
    let leaving = line_look(TvkAnim::Pop, Easing::Linear, LEAVING, Some(0.5));
    assert_eq!(leaving.scale, 1.0);
    let smooth = line_look(TvkAnim::Smooth, Easing::Linear, IDLE, None);
    assert_eq!(smooth.scale, 0.92, "the smooth CSS shrinks inactive lines");
  }

  #[test]
  fn a_transition_only_runs_while_a_line_changes() {
    let mut app = with_lyrics();
    paused_on_second_line(&mut app);
    assert!(!app.animation_needed(), "at rest: no timer");
    let start = Instant::now();
    tick(&mut app, start);
    assert!(app.lyrics.transition.is_some());
    assert!(app.animation_needed());
    tick(&mut app, start + Duration::from_millis(450));
    let progress = app
      .lyrics
      .transition
      .expect("still in progress")
      .progress_at(app.now);
    assert!(progress > 0.4 && progress < 0.6, "{progress}");
    let mut at = start + Duration::from_millis(900);
    tick(&mut app, at);
    assert!(
      app.lyrics.transition.is_none(),
      "finished after the duration"
    );
    let mut frames = 0;
    while app.animation_needed() {
      at += Duration::from_millis(500);
      tick(&mut app, at);
      frames += 1;
      assert!(frames < 20, "the scrolling does not stop");
    }
    tick(&mut app, at);
    assert!(app.lyrics.transition.is_none() && !app.animation_needed());
  }

  #[test]
  fn the_cover_mode_needs_no_frames_for_the_hidden_lyrics() {
    let mut app = with_lyrics();
    // Paused: the bars are at rest, only the scrolling of the lyrics asks for frames.
    app.lyrics.animation = super::super::scroll::ScrollAnimation::new(
      0.0,
      100.0,
      app.now,
      super::super::scroll::Easing::InOut,
    );
    assert!(app.animation_needed(), "lyrics visible and scrolling");
    app.settings.visual.tvk_cover_mode = true;
    assert!(!app.animation_needed());
    assert!(!app.main_ticker());
  }

  #[test]
  fn an_open_panel_and_a_paused_karaoke_need_no_frames() {
    let mut app = with_lyrics();
    app.settings.visual.tvk_visualizer = false;
    send(&mut app, TvkMessage::TogglePanel);
    send(&mut app, TvkMessage::Slider(TvkSlider::Size, 120));
    send(&mut app, TvkMessage::Anim(TvkAnim::Pop));
    assert!(!app.animation_needed() && !app.main_ticker());
  }

  #[test]
  fn the_karaoke_stays_drawn_while_it_leaves_and_the_frames_stop_afterwards() {
    let mut app = app();
    app.lyrics.lyrics = Some(Lyrics::parse(SYNCED, false));
    app.settings.visual.tvk_visualizer = false;
    app.lyrics.tvk_motion = crate::motion::TvkMotion::launched();
    app.update(Message::Lyrics(LyricsMessage::OpenTvk));
    let opened = app.now;
    assert!(app.tvk_shown() && app.animation_needed(), "tvk-in en cours");
    app.now = opened + Duration::from_millis(1000);
    assert!(
      app.animation_needed(),
      "the orbs turn while the view is open"
    );
    app.update(Message::Lyrics(LyricsMessage::CloseTvk));
    let closed = app.now;
    assert!(
      !app.lyrics.tvk_open,
      "the rest of the application sees the view closed"
    );
    assert!(
      app.tvk_shown() && app.animation_needed(),
      "tvk-out en cours"
    );
    app.now = closed + Duration::from_millis(319);
    assert!(app.tvk_shown());
    app.now = closed + Duration::from_millis(320);
    assert!(
      !app.tvk_shown() && !app.animation_needed(),
      "`.hidden`: nothing left to animate"
    );
  }

  #[test]
  fn opening_twice_keeps_the_first_entrance() {
    let mut app = app();
    app.lyrics.lyrics = Some(Lyrics::parse(SYNCED, false));
    app.lyrics.tvk_motion = crate::motion::TvkMotion::launched();
    app.update(Message::Lyrics(LyricsMessage::OpenTvk));
    let first = app.now;
    app.update(Message::Lyrics(LyricsMessage::OpenTvk));
    assert_eq!(app.lyrics.tvk_motion.orbit_seconds(first), 0.0);
    assert!(app.lyrics.tvk_motion.pose(first).is_some());
  }

  #[test]
  fn the_duration_of_a_transition_is_the_speed_setting() {
    let mut app = with_lyrics();
    app.settings.visual.tvk.speed = 300;
    paused_on_second_line(&mut app);
    let start = Instant::now();
    tick(&mut app, start);
    assert_eq!(
      app.lyrics.transition.map(|transition| transition.duration),
      Some(Duration::from_millis(300))
    );
    tick(&mut app, start + Duration::from_millis(300));
    assert!(app.lyrics.transition.is_none());
  }

  #[test]
  fn the_none_animation_and_the_other_surfaces_never_start_a_transition() {
    let mut app = with_lyrics();
    app.settings.visual.tvk.anim = TvkAnim::None;
    paused_on_second_line(&mut app);
    tick(&mut app, Instant::now());
    assert!(app.lyrics.transition.is_none());

    // Neither the closed panel nor mini lyrics have a transition here.
    let mut hidden = with_lyrics();
    hidden.lyrics.tvk_open = false;
    hidden.settings.side_panel = crate::ui::SidePanel::Closed;
    hidden.relayout();
    paused_on_second_line(&mut hidden);
    tick(&mut hidden, Instant::now());
    assert!(hidden.lyrics.transition.is_none());
  }

  #[test]
  fn the_panel_transition_lasts_the_lyric_duration_and_follows_the_ease() {
    let mut panel = with_lyrics();
    panel.lyrics.tvk_open = false;
    panel.settings.side_panel = crate::ui::SidePanel::Lyrics;
    panel.relayout();
    paused_on_second_line(&mut panel);
    let start = Instant::now();
    tick(&mut panel, start);
    assert_eq!(
      panel
        .lyrics
        .transition
        .map(|transition| transition.duration),
      Some(Duration::from_millis(480)),
      "`--lyric-duration` de inout"
    );
    assert_eq!(
      panel.panel_look(1).opacity,
      0.48,
      "start of the line that lights up"
    );
    assert_eq!(
      panel.panel_look(0).opacity,
      lyrics::NEXT_OPACITY,
      "it was the one to come"
    );
    tick(&mut panel, start + Duration::from_millis(240));
    let expected = 0.48 + 0.52 * Easing::InOut.apply_css(0.5);
    assert!((panel.panel_look(1).opacity - expected).abs() < 1e-4);
    assert!(
      panel.panel_look(1).opacity > 0.9,
      "inout is already at 88 % at mid-course"
    );
    panel.settings.visual.lyrics_ease = "linear".to_string();
    assert!(
      (panel.panel_look(1).opacity - 0.74).abs() < 1e-4,
      "linear: 240 ms of 480 ms"
    );
    tick(&mut panel, start + Duration::from_millis(480));
    assert!(panel.lyrics.transition.is_none());
    assert_eq!(panel.panel_look(1).opacity, 1.0);
    assert_eq!(panel.panel_look(0).opacity, 0.48);
    assert!(
      panel.lyrics.animation.is_none() && !panel.animation_needed(),
      "the subscription stops"
    );
  }

  #[test]
  fn the_panel_leaving_line_fades_out_while_the_new_one_lights() {
    let mut panel = with_lyrics();
    panel.lyrics.tvk_open = false;
    panel.settings.side_panel = crate::ui::SidePanel::Lyrics;
    panel.relayout();
    panel.playback.is_playing = false;
    panel.playback.position = Duration::from_secs_f64(1.5);
    let start = Instant::now();
    tick(&mut panel, start);
    assert_eq!(panel.lyrics.active, Some(0));
    panel.playback.position = Duration::from_secs_f64(3.5);
    tick(&mut panel, start + Duration::from_secs(1));
    assert_eq!(panel.lyrics.active, Some(1));
    let half = start + Duration::from_millis(1240);
    tick(&mut panel, half);
    let (entering, leaving) = (panel.panel_look(1).opacity, panel.panel_look(0).opacity);
    let eased = Easing::InOut.apply_css(0.5);
    let next = lyrics::NEXT_OPACITY;
    assert!(
      (entering - (next + (1.0 - next) * eased)).abs() < 1e-4,
      "{entering}"
    );
    assert!((leaving - (1.0 - 0.52 * eased)).abs() < 1e-4, "{leaving}");
    assert!(entering > leaving);
  }

  #[test]
  fn the_look_of_a_line_comes_from_the_running_transition() {
    let mut app = with_lyrics();
    paused_on_second_line(&mut app);
    let rest = app.tvk_look(0);
    assert_eq!(
      rest.opacity,
      lyrics::NEXT_OPACITY,
      "no active line yet: the first to come"
    );
    let start = Instant::now();
    tick(&mut app, start);
    assert_eq!(app.lyrics.active, Some(1));
    assert_eq!(
      app.tvk_look(1).opacity,
      0.35,
      "at the start of the transition"
    );
    tick(&mut app, start + Duration::from_millis(900));
    assert_eq!(app.tvk_look(1).opacity, 1.0);
    assert_eq!(app.tvk_look(0).opacity, 0.35);
    assert_eq!(app.tvk_look(2).opacity, lyrics::NEXT_OPACITY);
    assert_eq!(app.tvk_look(3).opacity, 0.35);
  }

  /// A change of line moves no opacity at once: the line that lights up, the one that leaves, the one that becomes
  /// next and the one that stops being it all start from what was shown.
  #[test]
  fn a_change_of_line_starts_from_the_opacities_on_screen() {
    let mut app = with_lyrics();
    app.lyrics.tvk_open = false;
    app.settings.side_panel = crate::ui::SidePanel::Lyrics;
    app.relayout();
    app.playback.is_playing = false;
    let start = Instant::now();
    let shown = |app: &App| {
      [0, 1, 2, 3].map(|index| {
        let look = app.panel_look(index);
        let words = look.opacity * (0.85 + 0.15 * look.lift);
        [look.opacity, words]
      })
    };
    for (position, at) in [(1.5, 0), (3.5, 1), (1.5, 2), (7.5, 3)] {
      // The transition of the step before is over.
      tick(&mut app, start + Duration::from_secs(at * 2 + 1));
      let before = shown(&app);
      app.playback.position = Duration::from_secs_f64(position);
      tick(&mut app, start + Duration::from_secs(at * 2 + 2));
      assert!(app.lyrics.transition.is_some());
      for (line, (old, new)) in before.into_iter().zip(shown(&app)).enumerate() {
        // The active line is drawn unlifted: its words are at its opacity.
        assert!((old[0] - new[0]).abs() < 1e-4, "{position}: line {line}");
      }
    }
  }

  #[test]
  fn the_next_line_is_the_next_one_with_words() {
    let lyrics = Lyrics::parse("[00:01.00]one\n[00:02.00]\n[00:03.00]two", false);
    assert_eq!(lyrics.next_line(None), Some(0), "before the first line");
    assert_eq!(lyrics.next_line(Some(0)), Some(2), "over a pause");
    assert_eq!(lyrics.next_line(Some(1)), Some(2), "during a pause");
    assert_eq!(lyrics.next_line(Some(2)), None);
    assert_eq!(Lyrics::parse("plain words", false).next_line(None), None);
  }

  #[test]
  fn the_compact_window_moves_its_lyrics_in_a_transition() {
    let mut app = with_lyrics();
    app.lyrics.tvk_open = false;
    app.settings.side_panel = crate::ui::SidePanel::Closed;
    app.update(Message::ToggleMiniMode);
    app.update(Message::ToggleMiniLyrics);
    app.update(Message::WindowResized(Size::new(420.0, 400.0)));
    app.relayout();
    paused_on_second_line(&mut app);
    tick(&mut app, Instant::now());
    assert!(app.lyrics.transition.is_some() && app.animation_needed());
  }

  #[test]
  fn size_weight_gap_and_font_change_the_layout_and_alignment_does_not() {
    let mut app = with_lyrics();
    let base = app.lyrics.layout.clone();
    let base_params = base.params.expect("layout");
    assert_eq!(
      base_params.spacing,
      line_spacing(&TvkStyle::default()),
      "the default keeps the current spacing"
    );
    assert_eq!(base_params.face.weight, Weight::Bold);
    send(&mut app, TvkMessage::Slider(TvkSlider::Size, 150));
    let params = app.lyrics.layout.params.unwrap();
    assert_eq!(params.font, base_params.font * 1.5);
    send(&mut app, TvkMessage::Slider(TvkSlider::Gap, 30));
    assert!((app.lyrics.layout.params.unwrap().spacing - 76.0 * ZOOM).abs() < 1e-3);
    send(&mut app, TvkMessage::Slider(TvkSlider::Weight, 400));
    assert_eq!(
      app.lyrics.layout.params.unwrap().face.weight,
      Weight::Normal
    );
    let gap = app.lyrics.layout.boxes[1].top - app.lyrics.layout.boxes[0].top;
    assert!(gap > base.boxes[1].top - base.boxes[0].top);
    let before = app.lyrics.layout.clone();
    send(&mut app, TvkMessage::Align(TvkAlign::Left));
    send(&mut app, TvkMessage::Anim(TvkAnim::Fade));
    assert_eq!(app.lyrics.layout, before);
  }

  #[test]
  fn the_panel_surface_keeps_its_own_layout() {
    let mut app = with_lyrics();
    app.lyrics.tvk_open = false;
    app.settings.visual.tvk.size = 160;
    app.relayout();
    let params = app.lyrics.layout.params.unwrap();
    // Riff CSS pixels converted to screen pixels: the size chosen for full screen does not pass.
    assert_eq!(
      params.font,
      crate::theme::tokens::css(crate::lyrics::state::PANEL_FONT)
    );
    assert_eq!(
      params.spacing,
      crate::theme::tokens::css(crate::lyrics::state::LINE_SPACING)
    );
  }

  #[test]
  fn the_weights_map_to_the_nine_steps_of_iced() {
    let expected = [
      (100, Weight::Thin),
      (200, Weight::ExtraLight),
      (300, Weight::Light),
      (400, Weight::Normal),
      (500, Weight::Medium),
      (600, Weight::Semibold),
      (700, Weight::Bold),
      (800, Weight::ExtraBold),
      (900, Weight::Black),
      (650, Weight::Bold),
      (999, Weight::Black),
    ];
    for (css, weight) in expected {
      assert_eq!(weight_of(css), weight, "{css}");
    }
  }

  #[test]
  fn a_stored_font_maps_to_its_choice_through_the_aliases_of_riff() {
    assert_eq!(TvkFont::from_stored("inherit"), TvkFont::Default);
    assert_eq!(TvkFont::from_stored("default"), TvkFont::Default);
    assert_eq!(TvkFont::from_stored("sf"), TvkFont::SfPro);
    assert_eq!(TvkFont::from_stored("SF Pro"), TvkFont::SfPro);
    assert_eq!(TvkFont::from_stored("serif"), TvkFont::Serif);
    assert_eq!(TvkFont::from_stored("rounded"), TvkFont::Rounded);
    assert_eq!(TvkFont::from_stored("mono"), TvkFont::Mono);
    assert_eq!(TvkFont::from_stored("condensed"), TvkFont::Condensed);
    assert_eq!(TvkFont::from_stored("Comic Sans"), TvkFont::Default);
    for font in TvkFont::ALL {
      assert_eq!(TvkFont::from_stored(font.stored()), font, "{font:?}");
    }
    assert_eq!(TvkFont::Default.stored(), "inherit");
    assert_eq!(TvkFont::Serif.stored(), "Georgia, 'Times New Roman', serif");
  }

  #[test]
  fn only_the_fonts_that_resolve_are_listed() {
    let none = |_: &str| false;
    assert_eq!(
      available_fonts(&none),
      vec![(TvkFont::Default, DEFAULT_FAMILY)]
    );
    let some = |name: &str| ["Georgia", "Consolas"].contains(&name);
    assert_eq!(
      available_fonts(&some),
      vec![
        (TvkFont::Default, DEFAULT_FAMILY),
        (TvkFont::Serif, "Georgia"),
        (TvkFont::Mono, "Consolas"),
      ]
    );
    let stack = |name: &str| ["Times New Roman", "JetBrains Mono", "Consolas"].contains(&name);
    let listed = available_fonts(&stack);
    assert!(
      listed.contains(&(TvkFont::Serif, "Times New Roman")),
      "CSS stack: first present"
    );
    assert!(listed.contains(&(TvkFont::Mono, "JetBrains Mono")));
  }

  #[test]
  fn a_font_that_is_not_listed_renders_as_the_default() {
    let list = vec![
      (TvkFont::Default, DEFAULT_FAMILY),
      (TvkFont::Serif, "Georgia"),
    ];
    assert_eq!(family_in(&list, TvkFont::Serif), "Georgia");
    assert_eq!(family_in(&list, TvkFont::Mono), DEFAULT_FAMILY);
    assert_eq!(family_in(&list, TvkFont::Default), DEFAULT_FAMILY);
  }
}

#[cfg(test)]
mod font_system_tests {
  use super::*;

  #[test]
  fn the_list_read_from_the_font_system_starts_with_the_default() {
    let list = fonts();
    assert_eq!(list[0], (TvkFont::Default, DEFAULT_FAMILY));
    let style = TvkStyle {
      font: TvkFont::Serif.stored().to_string(),
      ..TvkStyle::default()
    };
    let expected = family_in(list, TvkFont::Serif);
    let family = face(&style).family;
    if expected == DEFAULT_FAMILY {
      assert_eq!(family, Family::SansSerif);
    } else {
      assert_eq!(family, Family::Name(expected));
    }
  }

  #[test]
  fn the_default_choice_follows_the_interface_font() {
    assert_eq!(face(&TvkStyle::default()).family, Family::SansSerif);
    let style = TvkStyle {
      font: "unknown".to_string(),
      ..TvkStyle::default()
    };
    assert_eq!(face(&style).family, Family::SansSerif);
  }
}
