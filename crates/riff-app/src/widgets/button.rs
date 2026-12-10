//! Material Design 3 buttons: filled, tonal, text, icon, and navigation entry.
//!
//! Each active button has an animated hover (`--hl` and background in `.18s`, radius in `.22s`), the `.pressed` state (`on-surface` background at
//! 12%, held at least 180 ms) and the click ripple (`styles.css:6239-6246`, `7502-7524`, `app.js:2607-2638`), all read in
//! `ui.controls` by the button key: call site and label.

use super::focus::focusable;
use super::touch::{Touch, Touchable};
use crate::motion::{self, ControlKey, HoverMix};
use crate::theme::tokens::button_outline;
use crate::theme::tokens::touch as touch_tokens;
use crate::theme::{icons, tokens};
use iced::border;
use iced::widget::button::{Status, Style};
use iced::widget::{Button, button, container, text};
use iced::{Background, Border, Color, Element, Fill, Length, Theme};
use std::panic::Location;

const RADIUS: f32 = tokens::radius::BUTTON;
const LABEL_SIZE: f32 = tokens::text::CARD_TITLE;
const DISABLED_OPACITY: f32 = 0.38;
/// Focus ring radius of icon buttons.
const ICON_FOCUS_RADIUS: f32 = 4.0;

/// Button colors: resting background, hover background, label.
#[derive(Debug, Clone, Copy)]
struct Palette {
  background: Option<Color>,
  /// Hover background of the static styles (`filled_style` and the others); the animated hover paints `--hl` at rest.
  hovered: Option<Color>,
  label: Color,
}

/// Button shape in Riff: the pill loses 2 px of radius on hover (`28px` clamped at 20, toward `18px`), the round button 10% of its side
/// (`50%` to `40%`, `styles.css:7511-7520`).
#[derive(Debug, Clone, Copy)]
enum Shape {
  Pill,
  Round(f32),
  /// Navigation entry: `.nav-item` is not in the list at `styles.css:7508`, so neither background nor radius animate.
  Fixed,
}

impl Shape {
  /// Radius lost on hover, in screen pixels.
  fn shrink(self) -> f32 {
    match self {
      Self::Pill => {
        touch_tokens::PILL_REST.min(touch_tokens::PILL_HEIGHT / 2.0) - touch_tokens::PILL_HOVER
      }
      Self::Round(side) => (touch_tokens::ROUND_REST - touch_tokens::ROUND_HOVER) * side,
      Self::Fixed => 0.0,
    }
  }
}

fn filled_palette(theme: &Theme) -> Palette {
  let primary = theme.extended_palette().primary;
  Palette {
    background: Some(primary.base.color),
    hovered: Some(primary.strong.color),
    label: primary.base.text,
  }
}

fn tonal_palette(theme: &Theme) -> Palette {
  let palette = theme.extended_palette();
  Palette {
    background: Some(palette.secondary.weak.color),
    hovered: Some(palette.background.neutral.color),
    label: palette.secondary.weak.text,
  }
}

fn text_palette(theme: &Theme) -> Palette {
  let palette = theme.extended_palette();
  Palette {
    background: None,
    hovered: Some(palette.background.weak.color),
    label: palette.background.base.text,
  }
}

/// Contour of a button, the single definition of the shared look: `outline` of the scheme (the `strongest` background of
/// the iced theme) at [`button_outline::REST_ALPHA`], moving to [`button_outline::HOVER_ALPHA`] with `share` (hover progress, 0 to 1).
/// A border is drawn inside the button's bounds: it never moves the content.
fn outline_at(theme: &Theme, share: f32, radius: f32, opacity: f32) -> Border {
  let share = share.clamp(0.0, 1.0);
  let alpha =
    button_outline::REST_ALPHA + (button_outline::HOVER_ALPHA - button_outline::REST_ALPHA) * share;
  Border {
    color: theme
      .extended_palette()
      .background
      .strongest
      .color
      .scale_alpha(alpha * opacity),
    width: button_outline::WIDTH,
    radius: border::radius(radius),
  }
}

/// Contour for the buttons that draw their own style (`status` is iced's): same look as the shared buttons.
#[must_use]
pub fn outline(theme: &Theme, status: Status, radius: f32) -> Border {
  let share = f32::from(u8::from(matches!(
    status,
    Status::Hovered | Status::Pressed
  )));
  let opacity = if status == Status::Disabled {
    DISABLED_OPACITY
  } else {
    1.0
  };
  outline_at(theme, share, radius, opacity)
}

/// `style` with the shared contour: only the line's color and width are set, the radius of the style (animated or not) is kept.
#[must_use]
pub fn outlined(theme: &Theme, status: Status, style: Style) -> Style {
  let line = outline(theme, status, 0.0);
  Style {
    border: Border {
      color: line.color,
      width: line.width,
      radius: style.border.radius,
    },
    ..style
  }
}

fn style(palette: Palette, status: Status) -> Style {
  let fill = match status {
    Status::Hovered | Status::Pressed => palette.hovered.or(palette.background),
    Status::Active | Status::Disabled => palette.background,
  };
  let opacity = if status == Status::Disabled {
    DISABLED_OPACITY
  } else {
    1.0
  };
  Style {
    background: fill.map(|color| Background::Color(color.scale_alpha(opacity))),
    text_color: palette.label.scale_alpha(opacity),
    border: border::rounded(RADIUS),
    ..Style::default()
  }
}

/// Blends two backgrounds in premultiplied alpha, like a CSS `background-color` transition; `None` is transparent.
fn mix_fill(from: Option<Color>, to: Option<Color>, share: f32) -> Option<Color> {
  if share <= 0.0 {
    return from;
  }
  if share >= 1.0 {
    return to;
  }
  let side =
    |color: Option<Color>| color.map_or([0.0; 4], |c| [c.r * c.a, c.g * c.a, c.b * c.a, c.a]);
  let (a, b) = (side(from), side(to));
  let lerp = |i: usize| a[i] + (b[i] - a[i]) * share;
  let alpha = lerp(3);
  (alpha > 0.0).then(|| Color::from_rgba(lerp(0) / alpha, lerp(1) / alpha, lerp(2) / alpha, alpha))
}

/// `layer` is painted over `fill` (`source over` compositing).
fn over(fill: Color, layer: Color) -> Color {
  let alpha = layer.a + fill.a * (1.0 - layer.a);
  let channel = |top: f32, below: f32| (top * layer.a + below * fill.a * (1.0 - layer.a)) / alpha;
  Color::from_rgba(
    channel(layer.r, fill.r),
    channel(layer.g, fill.g),
    channel(layer.b, fill.b),
    alpha,
  )
}

/// Hover progress: the transition's once the pointer has been seen entering or leaving, otherwise iced's state (settled screen).
fn hover_share(status: Status, mix: HoverMix, tracked: f32) -> f32 {
  if mix.tracked {
    tracked
  } else {
    f32::from(u8::from(matches!(
      status,
      Status::Hovered | Status::Pressed
    )))
  }
}

fn press_share(status: Status, mix: HoverMix) -> f32 {
  if mix.tracked || status != Status::Pressed {
    mix.press
  } else {
    1.0
  }
}

/// Corner radius at hover progress `mix`.
fn radius_at(shape: Shape, status: Status, mix: HoverMix) -> f32 {
  RADIUS - shape.shrink() * hover_share(status, mix, mix.shape)
}

/// Animated style: background between rest and hover, then the `.pressed` background: `on-surface` at 12% under the 12% `--hl` layer, i.e.
/// 22.56% opacity (`styles.css:6244`, `7523`).
fn animated_style(
  theme: &Theme,
  palette: Palette,
  shape: Shape,
  status: Status,
  mix: HoverMix,
) -> Style {
  if status == Status::Disabled {
    return Style {
      border: outline(theme, status, RADIUS),
      ..style(palette, status)
    };
  }
  let on_surface = theme.extended_palette().background.base.text;
  let rest = palette.background;
  // `--hl: 8%`: `on-surface` layer at 8% painted over the resting background (`styles.css:7507`, `7517`), never another background color.
  let layer = on_surface.scale_alpha(touch_tokens::HOVER_SHARE);
  let hovered = Some(rest.map_or(layer, |fill| over(fill, layer)));
  let fill = mix_fill(rest, hovered, hover_share(status, mix, mix.color));
  let layers = 1.0 - (1.0 - touch_tokens::PRESS_SHARE) * (1.0 - touch_tokens::PRESS_SHARE);
  let fill = mix_fill(
    fill,
    Some(on_surface.scale_alpha(layers)),
    press_share(status, mix),
  );
  Style {
    background: fill.map(Background::Color),
    text_color: palette.label,
    border: outline_at(
      theme,
      hover_share(status, mix, mix.color),
      radius_at(shape, status, mix),
      1.0,
    ),
    ..Style::default()
  }
}

/// Filled button style.
#[must_use]
pub fn filled_style(theme: &Theme, status: Status) -> Style {
  style(filled_palette(theme), status)
}

/// Tonal button style.
#[must_use]
pub fn tonal_style(theme: &Theme, status: Status) -> Style {
  style(tonal_palette(theme), status)
}

/// Text button style.
#[must_use]
pub fn text_style(theme: &Theme, status: Status) -> Style {
  style(text_palette(theme), status)
}

/// Focusable wrapper with the press, the ripple and, depending on `shape`, the animated hover. Without a message the button is disabled: none of this applies.
fn wrap<'a, Message: Touchable + 'a>(
  widget: Button<'a, Message>,
  message: Option<Message>,
  key: ControlKey,
  flavour: fn(&Theme) -> Palette,
  shape: Shape,
) -> Element<'a, Message> {
  let enabled = message.is_some();
  let mix = motion::view_mix(key);
  let mut focus = focusable(widget.on_press_maybe(message.clone()))
    .on_activate(message)
    .radius(match shape {
      Shape::Round(_) => ICON_FOCUS_RADIUS,
      _ => RADIUS,
    });
  if enabled {
    let status = if mix.hovered {
      Status::Hovered
    } else {
      Status::Active
    };
    let touch = Touch::new(
      key,
      move |theme| flavour(theme).label,
      radius_at(shape, status, mix),
    );
    if let Some(touch) = touch {
      focus = focus.touch(match shape {
        Shape::Fixed => touch,
        _ => touch.hover(key),
      });
    }
  }
  focus.into()
}

#[track_caller]
fn labeled<'a, Message: Touchable + 'a>(
  label: String,
  message: Option<Message>,
  flavour: fn(&Theme) -> Palette,
) -> Element<'a, Message> {
  let key = motion::touch_key(Location::caller(), &label);
  let mix = motion::view_mix(key);
  let widget = button(text(label).size(LABEL_SIZE))
    .padding([9, 20])
    .style(move |theme, status| animated_style(theme, flavour(theme), Shape::Pill, status, mix));
  wrap(widget, message, key, flavour, Shape::Pill)
}

/// Filled button. Without a message: disabled.
#[track_caller]
pub fn filled<'a, Message: Touchable + 'a>(
  label: impl Into<String>,
  message: Option<Message>,
) -> Element<'a, Message> {
  labeled(label.into(), message, filled_palette)
}

/// Tonal button. Without a message: disabled.
#[track_caller]
pub fn tonal<'a, Message: Touchable + 'a>(
  label: impl Into<String>,
  message: Option<Message>,
) -> Element<'a, Message> {
  labeled(label.into(), message, tonal_palette)
}

/// Text button. Without a message: disabled.
#[track_caller]
pub fn text_button<'a, Message: Touchable + 'a>(
  label: impl Into<String>,
  message: Option<Message>,
) -> Element<'a, Message> {
  labeled(label.into(), message, text_palette)
}

/// Icon button of the given size. Without a message: disabled.
#[track_caller]
pub fn icon<'a, Message: Touchable + 'a>(
  glyph: &'a str,
  message: Option<Message>,
  width: impl Into<Length>,
  height: impl Into<Length>,
) -> Element<'a, Message> {
  let key = motion::touch_key(Location::caller(), glyph);
  icon_button(
    icons::glyph(glyph, LABEL_SIZE),
    key,
    message,
    width,
    height,
    true,
  )
}

/// Like [`icon`] without the contour: for the caption buttons of a title bar, which fill its whole height and have no edge of their own.
#[track_caller]
pub fn icon_flat<'a, Message: Touchable + 'a>(
  glyph: &'a str,
  message: Option<Message>,
  width: impl Into<Length>,
  height: impl Into<Length>,
) -> Element<'a, Message> {
  let key = motion::touch_key(Location::caller(), glyph);
  icon_button(
    icons::glyph(glyph, LABEL_SIZE),
    key,
    message,
    width,
    height,
    false,
  )
}

/// Like [`icon`], with the icon at `css_px` CSS pixels: Riff draws the same SVG at 14, 15, 16
/// or 18 px depending on where it is used.
#[track_caller]
pub fn icon_px<'a, Message: Touchable + 'a>(
  glyph: &'a str,
  css_px: f32,
  message: Option<Message>,
  width: impl Into<Length>,
  height: impl Into<Length>,
) -> Element<'a, Message> {
  let key = motion::touch_key(Location::caller(), glyph);
  icon_button(
    icons::glyph_px(glyph, css_px),
    key,
    message,
    width,
    height,
    true,
  )
}

fn icon_button<'a, Message: Touchable + 'a>(
  label: Element<'a, Message>,
  key: ControlKey,
  message: Option<Message>,
  width: impl Into<Length>,
  height: impl Into<Length>,
  outlined: bool,
) -> Element<'a, Message> {
  let (width, height) = (width.into(), height.into());
  let side = match (width, height) {
    (Length::Fixed(w), Length::Fixed(h)) => w.min(h),
    (Length::Fixed(side), _) | (_, Length::Fixed(side)) => side,
    _ => touch_tokens::PILL_HEIGHT,
  };
  let shape = Shape::Round(side);
  let mix = motion::view_mix(key);
  let widget = button(container(label).center(Fill))
    .padding(0)
    .width(width)
    .height(height)
    .style(move |theme, status| {
      let mut style = animated_style(theme, text_palette(theme), shape, status, mix);
      if !outlined {
        style.border.width = 0.0;
      }
      style
    });
  wrap(widget, message, key, text_palette, shape)
}

/// Sidebar navigation entry.
#[track_caller]
pub fn nav_item<'a, Message: Touchable + 'a>(
  label: String,
  selected: bool,
  message: Message,
) -> Element<'a, Message> {
  let key = motion::touch_key(Location::caller(), &label);
  let flavour: fn(&Theme) -> Palette = if selected {
    tonal_palette
  } else {
    text_palette
  };
  let widget = button(text(label).size(LABEL_SIZE))
    .padding([9, 16])
    .width(Fill)
    .style(move |theme, status| style(flavour(theme), status));
  wrap(widget, Some(message), key, flavour, Shape::Fixed)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn tracked(color: f32, shape: f32, press: f32) -> HoverMix {
    HoverMix {
      color,
      shape,
      press,
      hovered: color > 0.5,
      tracked: true,
    }
  }

  #[test]
  fn fills_mix_in_premultiplied_alpha_so_a_transparent_end_keeps_the_hue() {
    let red = Color::from_rgb(1.0, 0.0, 0.0);
    let half = mix_fill(None, Some(red), 0.5).expect("half");
    assert!((half.a - 0.5).abs() < 1e-6);
    assert!((half.r - 1.0).abs() < 1e-6 && half.g == 0.0, "hue kept");
    assert_eq!(mix_fill(None, None, 0.5), None);
    assert_eq!(mix_fill(Some(red), None, 0.0), Some(red));
    assert_eq!(mix_fill(Some(red), None, 1.0), None);
  }

  #[test]
  fn a_tracked_button_follows_the_transition_not_the_iced_status() {
    let theme = Theme::Dark;
    let rest = animated_style(
      &theme,
      text_palette(&theme),
      Shape::Pill,
      Status::Active,
      tracked(0.0, 0.0, 0.0),
    );
    // Pointer already over it but the track just started: still at rest.
    let early = animated_style(
      &theme,
      text_palette(&theme),
      Shape::Pill,
      Status::Hovered,
      tracked(0.0, 0.0, 0.0),
    );
    assert_eq!(rest.background, early.background);
    assert_eq!(rest.border.radius, early.border.radius);
    // Settled screen (no track): iced's state is authoritative.
    let still = animated_style(
      &theme,
      text_palette(&theme),
      Shape::Pill,
      Status::Hovered,
      HoverMix::default(),
    );
    let done = animated_style(
      &theme,
      text_palette(&theme),
      Shape::Pill,
      Status::Hovered,
      tracked(1.0, 1.0, 0.0),
    );
    assert_eq!(still.background, done.background);
    assert_eq!(still.border.radius, done.border.radius);
  }

  #[test]
  fn the_pill_loses_two_pixels_of_radius_and_a_round_button_a_tenth_of_its_side() {
    let theme = Theme::Dark;
    let radius = |shape, mix| {
      animated_style(&theme, text_palette(&theme), shape, Status::Active, mix)
        .border
        .radius
        .top_left
    };
    assert!((radius(Shape::Pill, tracked(0.0, 0.0, 0.0)) - RADIUS).abs() < 1e-5);
    let pill = radius(Shape::Pill, tracked(1.0, 1.0, 0.0));
    assert!((RADIUS - pill - 2.0 * tokens::ZOOM).abs() < 1e-4, "{pill}");
    let round = radius(Shape::Round(34.0), tracked(1.0, 1.0, 0.0));
    assert!((RADIUS - round - 3.4).abs() < 1e-4, "{round}");
    assert!((radius(Shape::Fixed, tracked(1.0, 1.0, 0.0)) - RADIUS).abs() < 1e-5);
  }

  #[test]
  fn hover_paints_on_surface_at_8_percent_over_the_rest_fill() {
    let theme = Theme::Dark;
    let on_surface = theme.extended_palette().background.base.text;
    let fill = |palette: Palette, mix| {
      let style = animated_style(&theme, palette, Shape::Pill, Status::Active, mix);
      let Some(Background::Color(color)) = style.background else {
        panic!("background expected");
      };
      color
    };
    let primary = filled_palette(&theme).background.expect("rest");
    let lit = fill(filled_palette(&theme), tracked(1.0, 1.0, 0.0));
    assert!((lit.r - (0.92 * primary.r + 0.08 * on_surface.r)).abs() < 1e-5);
    assert!(
      lit.r > primary.r && lit.g > primary.g,
      "the button lightens"
    );
    let text = fill(text_palette(&theme), tracked(1.0, 1.0, 0.0));
    assert!((text.a - 0.08).abs() < 1e-6 && (text.r - on_surface.r).abs() < 1e-6);
  }

  #[test]
  fn every_shared_button_has_a_one_pixel_contour_that_strengthens_on_hover() {
    let theme = Theme::Dark;
    let line = theme.extended_palette().background.strongest.color;
    let border = |palette: Palette, status, mix| {
      animated_style(&theme, palette, Shape::Pill, status, mix).border
    };
    for palette in [
      text_palette(&theme),
      tonal_palette(&theme),
      filled_palette(&theme),
    ] {
      let rest = border(palette, Status::Active, tracked(0.0, 0.0, 0.0));
      let hover = border(palette, Status::Active, tracked(1.0, 1.0, 0.0));
      assert_eq!(rest.width, button_outline::WIDTH);
      assert_eq!(
        hover.width, rest.width,
        "the width never changes: no layout shift"
      );
      assert_eq!(
        (rest.color.r, rest.color.g, rest.color.b),
        (line.r, line.g, line.b)
      );
      assert!((rest.color.a - line.a * button_outline::REST_ALPHA).abs() < 1e-6);
      assert!((hover.color.a - line.a * button_outline::HOVER_ALPHA).abs() < 1e-6);
      assert!(hover.color.a > rest.color.a);
    }
    let disabled = border(text_palette(&theme), Status::Disabled, HoverMix::default());
    assert!(
      disabled.color.a < line.a * button_outline::REST_ALPHA,
      "dimmed like the label"
    );
  }

  #[test]
  fn the_contour_helper_of_hand_made_styles_matches_the_shared_one() {
    let theme = Theme::Dark;
    let shared = animated_style(
      &theme,
      text_palette(&theme),
      Shape::Fixed,
      Status::Hovered,
      HoverMix::default(),
    )
    .border;
    assert_eq!(outline(&theme, Status::Hovered, RADIUS), shared);
    assert_eq!(outline(&theme, Status::Pressed, RADIUS), shared);
    assert!(outline(&theme, Status::Active, RADIUS).color.a < shared.color.a);
  }

  #[test]
  fn outlining_a_style_keeps_its_fill_and_its_radius() {
    let theme = Theme::Dark;
    let style = Style {
      background: Some(Background::Color(Color::WHITE)),
      text_color: Color::BLACK,
      border: border::rounded(7.0),
      ..Style::default()
    };
    let outlined = outlined(&theme, Status::Hovered, style);
    let line = outline(&theme, Status::Hovered, 0.0);
    assert_eq!(outlined.background, style.background);
    assert_eq!(outlined.text_color, style.text_color);
    assert_eq!(outlined.border.radius, style.border.radius);
    assert_eq!(outlined.border.width, line.width);
    assert_eq!(outlined.border.color, line.color);
  }

  #[test]
  fn pressed_replaces_the_fill_by_on_surface_at_22_56_percent() {
    let theme = Theme::Dark;
    let style = animated_style(
      &theme,
      filled_palette(&theme),
      Shape::Pill,
      Status::Active,
      tracked(0.0, 0.0, 1.0),
    );
    let Some(Background::Color(fill)) = style.background else {
      panic!("background expected");
    };
    assert!((fill.a - (1.0 - 0.88 * 0.88)).abs() < 1e-5);
  }
}
