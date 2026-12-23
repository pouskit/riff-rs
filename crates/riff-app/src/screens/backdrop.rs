//! Window backgrounds and the bar's background visualizer.

use crate::app::{App, DEFAULT_WINDOW, Message};
use crate::theme::ThemeSource;
use crate::theme::tokens::mesh as mesh_tokens;
use crate::theme::tokens::playlist_detail as hero;
use crate::visuals::canvas::BarCanvas;
use crate::visuals::immersive::ImmersiveProgram;
use crate::visuals::mesh::{self, MeshKey, MeshProgram};
use crate::visuals::state::{Layer, crossfade_opacities};
use crate::visuals::viz;
use iced::gradient::Linear;
use iced::widget::image::Handle;
use iced::widget::{canvas, container, image, shader, space, stack};
use iced::{Color, ContentFit, Element, Fill, Gradient, Length, Padding, Radians, Rectangle};
use std::time::Instant;

/// Rounding of `Math.round`: half goes up.
fn js_round(value: f64) -> f64 {
  (value + 0.5).floor()
}

/// `rgbToHsl` (`app.js:1056-1071`): hue in degrees, saturation and lightness in percent, rounded to the integer.
fn rgb_to_hsl([red, green, blue]: [u8; 3]) -> (f64, f64, f64) {
  let [r, g, b] = [red, green, blue].map(|value| f64::from(value) / 255.0);
  let (max, min) = (r.max(g).max(b), r.min(g).min(b));
  let lightness = f64::midpoint(max, min);
  if max == min {
    return (0.0, 0.0, js_round(lightness * 100.0));
  }
  let delta = max - min;
  let saturation = if lightness > 0.5 {
    delta / (2.0 - max - min)
  } else {
    delta / (max + min)
  };
  let hue = if max == r {
    ((g - b) / delta + if g < b { 6.0 } else { 0.0 }) / 6.0
  } else if max == g {
    ((b - r) / delta + 2.0) / 6.0
  } else {
    ((r - g) / delta + 4.0) / 6.0
  };
  (
    js_round(hue * 360.0),
    js_round(saturation * 100.0),
    js_round(lightness * 100.0),
  )
}

/// `hslToHex` (`app.js:1073-1078`).
fn hsl_to_rgb(hue: f64, saturation: f64, lightness: f64) -> [u8; 3] {
  let (s, l) = (saturation / 100.0, lightness / 100.0);
  let a = s * l.min(1.0 - l);
  let channel = |n: f64| {
    let k = (n + hue / 30.0) % 12.0;
    let value = l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
    js_round(value * 255.0).clamp(0.0, 255.0) as u8
  };
  [channel(0.0), channel(8.0), channel(4.0)]
}

/// `mixHex(a, b, t)` (`app.js:1558-1565`): integer mix per channel.
fn mix_hex(a: [u8; 3], b: [u8; 3], part: f64) -> [u8; 3] {
  let channel = |a: u8, b: u8| {
    js_round(f64::from(a) + (f64::from(b) - f64::from(a)) * part).clamp(0.0, 255.0) as u8
  };
  [
    channel(a[0], b[0]),
    channel(a[1], b[1]),
    channel(a[2], b[2]),
  ]
}

/// The two colors that `applyTheme` passes to `updateMeshGradient` (`app.js:1831-1838`), which then mixes them with gray
/// (`app.js:1688-1693`): the raw accent and its hue plus 40 degrees (`app.js:1827-1830`, `accent2` null), `#9E9E9E` and `#757575`
/// at 8 % intensity, then `mixHex(c, '#9E9E9E', 1 - k)` with `riff_adv_mesh_follow_intensity` (true by default).
#[must_use]
pub fn mesh_colors(accent: [u8; 3], intensity: u8, follow_intensity: bool) -> ([u8; 3], [u8; 3]) {
  let (hue, saturation, lightness) = rgb_to_hsl(accent);
  let second = hsl_to_rgb((hue + 40.0) % 360.0, saturation, lightness);
  let (first, second) = if intensity < 8 {
    ([0x9E; 3], [0x75; 3])
  } else {
    (accent, second)
  };
  if follow_intensity {
    let keep = (f64::from(intensity) / 100.0).clamp(0.0, 1.0);
    (
      mix_hex(first, [0x9E; 3], 1.0 - keep),
      mix_hex(second, [0x9E; 3], 1.0 - keep),
    )
  } else {
    (first, second)
  }
}

/// Raw accent of the theme: the color of the settings, or the color taken from the cover in the "Auto (album)" theme (riff-rs takes
/// only one color from the cover: `analysis.accent2` does not exist, so the second color is the hue plus 40 degrees).
fn mesh_accent(app: &App) -> [u8; 3] {
  let rgb = match &app.theme.source {
    ThemeSource::Cover(rgb) => *rgb,
    _ => app
      .settings
      .theme_accent
      .parse()
      .unwrap_or(crate::theme::scheme::DEFAULT_SOURCE),
  };
  [rgb.red, rgb.green, rgb.blue]
}

/// Colors and mode of the layer: everything that goes into `meshKey` (`app.js:1695`), a change restarts `meshFloat`.
#[must_use]
pub fn mesh_key(app: &App) -> MeshKey {
  let (first, second) = mesh_colors(
    mesh_accent(app),
    app.settings.theme_intensity,
    app.settings.visual.mesh_follow_intensity,
  );
  MeshKey {
    first,
    second,
    dark: app.theme.dark,
    brightness: app.settings.visual.mesh_brightness,
    follow_intensity: app.settings.visual.mesh_follow_intensity,
  }
}

/// Drawing of the mesh (`updateMeshGradient`): the background layer (`inset: -40px`, `slot` 0) or the settings preview (`inset: -20px`,
/// `slot` 1). `started`: display instant of the layer, from which the `meshFloat` point is derived on the `App` clock.
#[must_use]
pub fn mesh_program(
  app: &App,
  started: Option<Instant>,
  inset: f32,
  radius: f32,
  slot: u32,
) -> MeshProgram {
  let visual = &app.settings.visual;
  let key = mesh_key(app);
  let background = app.theme.scheme.background;
  // `meshFloat` is `infinite`: the reduction lets it finish in one iteration without fill (back to `transform: none`, the
  // first keyframe) and `body.perf` removes it (`styles.css:7542`). In both cases the layer stays displayed, motionless.
  let phase = visual
    .mesh
    .period_secs()
    .zip(started)
    .filter(|_| !crate::motion::mesh_frozen())
    .map_or(0.0, |(period, start)| {
      mesh::phase(app.now.saturating_duration_since(start), period)
    });
  // The widget redraws itself unless the layer is frozen, the clock is pinned (bench) or nothing is visible. While the
  // 60 Hz timer runs, each frame rebuilds the view with `phase`: a second deadline grid would double the redraws.
  let motion = visual
    .mesh
    .period_secs()
    .zip(started)
    .filter(|_| {
      !crate::motion::mesh_frozen()
        && !app.visuals.pinned_clock
        && !app.is_minimized()
        && !app.main_ticker()
    })
    .map(|(period_secs, started)| mesh::MeshMotion {
      started,
      period_secs,
    });
  MeshProgram {
    config: visual.mesh,
    first: Color::from_rgb8(key.first[0], key.first[1], key.first[2]),
    second: Color::from_rgb8(key.second[0], key.second[1], key.second[2]),
    // `--md-sys-color-background` (`app.js:1273`, `1310`): `scheme.background`, not `surface` (tone 8).
    background: Color::from_rgb8(background.red, background.green, background.blue),
    brightness: visual.mesh_brightness as f32 / 100.0,
    dark: key.dark,
    phase,
    motion,
    inset,
    radius,
    slot,
  }
}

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

/// Background layers, from lowest to highest. `#cover-bg` hides `#custom-bg` and the mesh, as in Riff.
#[must_use]
pub fn layers(app: &App) -> Vec<Element<'_, Message>> {
  if app.immersive_active() {
    return vec![immersive_layer(app)];
  }
  let visual = &app.settings.visual;
  // `body.perf #cover-bg { display: none }` (`styles.css:8393`); `body.cover-bg-on` already hides the mesh and the custom background.
  if visual.cover_bg && crate::motion::perf() {
    return Vec::new();
  }
  if let Some(picture) = layer_image(
    &app.visuals.cover_bg,
    ContentFit::Cover,
    visual.cover_bg_brightness as f32 / 100.0,
  ) {
    return vec![picture];
  }
  if visual.cover_bg {
    return Vec::new();
  }
  let mut layers = Vec::new();
  if app.mesh_shown() {
    let program = mesh_program(app, app.visuals.mesh_started, mesh_tokens::INSET, 0.0, 0);
    layers.push(shader(program).width(Fill).height(Fill).into());
  }
  layers.extend(layer_image(
    &app.visuals.custom_bg,
    ContentFit::Cover,
    visual.bg_opacity as f32 / 100.0,
  ));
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
    liquid: app.visuals.liquid_points.clone(),
    connected: visual.viz_connected,
    color: Color {
      a: visual.bar_viz_opacity as f32 / 100.0,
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

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_mesh_colors_follow_the_raw_accent_and_its_hue_plus_forty() {
    // Values recomputed with `rgbToHsl`, `hslToHex` and `mixHex` copied from `app.js:1056-1078`, `1558-1565` (node script).
    let accent = [0x52, 0x47, 0xD1];
    assert_eq!(
      mesh_colors(accent, 85, true),
      ([93, 84, 201], [172, 84, 201])
    );
    assert_eq!(
      mesh_colors(accent, 100, true),
      ([82, 71, 209], [175, 71, 209])
    );
    assert_eq!(
      mesh_colors(accent, 85, false),
      ([82, 71, 209], [175, 71, 209]),
      "without intensity tracking: raw colors"
    );
    assert_eq!(
      mesh_colors([0xD1, 0x47, 0x52], 85, true),
      ([201, 84, 93], [201, 153, 84])
    );
  }

  #[test]
  fn the_mesh_goes_grey_below_eight_percent_of_intensity() {
    // `mono = intensity < 8`: `#9E9E9E` and `#757575`, still mixed with gray by `mixHex` (`app.js:1838`, `1690-1693`).
    assert_eq!(
      mesh_colors([0x52, 0x47, 0xD1], 5, true),
      ([158; 3], [156; 3])
    );
    assert_eq!(
      mesh_colors([0x52, 0x47, 0xD1], 5, false),
      ([0x9E; 3], [0x75; 3])
    );
    assert_eq!(mesh_colors([0, 0, 0], 50, true), ([79; 3], [79; 3]));
  }
}
