//! Window backgrounds and the bar's background visualizer.

use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::theme::tokens::playlist_detail as hero;
use crate::visuals::canvas::BarCanvas;
use crate::visuals::immersive::ImmersiveProgram;
use crate::visuals::state::{Layer, crossfade_opacities};
use crate::visuals::viz;
use iced::gradient::Linear;
use iced::widget::image::Handle;
use iced::widget::{canvas, container, image, shader, space, stack};
use iced::{Color, ContentFit, Element, Fill, Gradient, Length, Padding, Radians, Rectangle};

/// Full-screen immersive mode layer (1-pass WGSL shader: cover blur, 1000 ms crossfade, brightness, and dithering).
#[must_use]
pub fn immersive_layer(app: &App) -> Element<'_, Message> {
  shader(immersive_program(app))
    .width(Fill)
    .height(Fill)
    .into()
}

/// What the immersive shader draws now.
pub(crate) fn immersive_program(app: &App) -> ImmersiveProgram {
  ImmersiveProgram::from_layer(
    &app.visuals.immersive_bg,
    f32::from(app.settings.immersive.brightness) / 100.0,
    app.theme_fade.body.value(app.now),
  )
}

/// Background layers, from lowest to highest.
#[must_use]
pub fn layers(app: &App) -> Vec<Element<'_, Message>> {
  if app.immersive_active() {
    return vec![immersive_layer(app)];
  }
  let mut layers = Vec::new();
  layers.extend(layer_image(&app.visuals.custom_bg, ContentFit::Cover, 1.0));
  layers
}

/// Image of a visual: alone, or cross-faded between the old one (below) and the new one (above). An empty side gives
/// a fade to or from nothing.
#[must_use]
pub fn layer_image(layer: &Layer, fit: ContentFit, opacity: f32) -> Option<Element<'_, Message>> {
  layer_image_rounded(layer, fit, opacity, 0.0)
}

/// Like [`layer_image`], rounded corners: the `overflow: hidden` of a parent with `border-radius`.
#[must_use]
pub fn layer_image_rounded(
  layer: &Layer,
  fit: ContentFit,
  opacity: f32,
  radius: f32,
) -> Option<Element<'_, Message>> {
  let picture = |handle: &Handle, opacity: f32| {
    image(handle.clone())
      .width(Fill)
      .height(Fill)
      .content_fit(fit)
      .opacity(opacity)
      .border_radius(radius)
  };
  let Some(fade) = &layer.fade else {
    return layer
      .current
      .as_ref()
      .map(|current| picture(current, opacity).into());
  };
  match (&fade.from, &layer.current) {
    (None, None) => None,
    (Some(from), None) => Some(picture(from, opacity * (1.0 - fade.progress)).into()),
    (None, Some(current)) => Some(picture(current, opacity * fade.progress).into()),
    (Some(from), Some(current)) => {
      let (below, top) = crossfade_opacities(opacity, fade.progress);
      Some(
        stack![picture(from, below), picture(current, top)]
          .width(Fill)
          .height(Fill)
          .into(),
      )
    }
  }
}

/// `.hero-fx` of detail pages: the blurred cover (`blur(70px) saturate(1.5) brightness(0.5)`, `scale(1.3)`) on the
/// top 70 % of the window, faded by a mask from top to bottom (`styles.css:5017-5031`, `8403`). `left` is the edge
/// left of the page: the sidebar stays on top. The blur is precomputed in `visuals::blur`; `brightness(0.5)` is a
/// black veil and the mask a gradient of the page color, which gives the same result on the page background.
#[must_use]
pub fn hero_glow(app: &App, page: Color, left: f32) -> Option<Element<'_, Message>> {
  if app.has_backdrop() {
    return None;
  }
  let layer = &app.visuals.hero_bg;
  let window = app.window.size.unwrap_or(DEFAULT_WINDOW);
  let height = window.height * hero::HERO_HEIGHT_SHARE * hero::HERO_SCALE;
  let picture = |handle: &Handle, opacity: f32| {
    let mut picture = image(handle.clone())
      .width(Fill)
      .height(Length::Fixed(height))
      .content_fit(ContentFit::Fill)
      .opacity(opacity);
    if let Handle::Rgba {
      width,
      height: rows,
      ..
    } = handle
    {
      let start = ((left / window.width) * *width as f32).round() as u32;
      picture = picture.crop(Rectangle {
        x: start.min(width.saturating_sub(1)),
        y: 0,
        width: width.saturating_sub(start).max(1),
        height: *rows,
      });
    }
    picture
  };
  let (pictures, visible): (Element<'_, Message>, f32) = match (&layer.fade, &layer.current) {
    (None, None) => return None,
    (None, Some(current)) => (picture(current, 1.0).into(), 1.0),
    (Some(fade), current) => match (&fade.from, current) {
      (None, None) => return None,
      (Some(from), None) => (
        picture(from, 1.0 - fade.progress).into(),
        1.0 - fade.progress,
      ),
      (None, Some(current)) => (picture(current, fade.progress).into(), fade.progress),
      (Some(from), Some(current)) => {
        let (below, top) = crossfade_opacities(1.0, fade.progress);
        (
          stack![picture(from, below), picture(current, top)].into(),
          1.0,
        )
      }
    },
  };
  let dim = Color::from_rgba(0.0, 0.0, 0.0, (1.0 - hero::HERO_BRIGHTNESS) * visible);
  let clear = Color { a: 0.0, ..page };
  let mask = Linear::new(Radians::PI)
    .add_stop(0.0, clear)
    .add_stop(hero::HERO_MASK_OPAQUE, clear)
    .add_stop(1.0, page);
  let layer = |style: container::Style| {
    container(space())
      .width(Fill)
      .height(Length::Fixed(height))
      .style(move |_| style)
  };
  Some(
    container(stack![
      pictures,
      layer(container::Style::default().background(dim)),
      layer(container::Style::default().background(Gradient::Linear(mask))),
    ])
    .width(Fill)
    .height(Fill)
    .clip(true)
    .into(),
  )
}

/// `#bottom-visualizer`: above the playbar, without taking space.
#[must_use]
pub fn bar_visualizer(app: &App, bar_height: f32) -> Option<Element<'_, Message>> {
  let visual = &app.settings.visual;
  if !visual.bar_wave || !visual.bar_viz_behind || app.player.current.is_none() {
    return None;
  }
  let primary = app.theme.theme.palette().primary;
  let program = BarCanvas {
    heights: app.visuals.bar.symmetric(),
    color: Color {
      a: viz::BAR_OPACITY,
      ..primary
    },
  };
  Some(
    container(canvas(program).width(Fill).height(viz::BAR_HEIGHT))
      .width(Fill)
      .height(Fill)
      .padding(Padding {
        top: 0.0,
        right: 16.0,
        bottom: bar_height - 4.0,
        left: 16.0,
      })
      .align_bottom(Fill)
      .into(),
  )
}
