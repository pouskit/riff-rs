//! Background orbs of the full-screen view (`.tvk-ambient-blob.b1-b4`, `tvkOrbit1-4`, `styles.css:6323-6384`): four ellipses of the
//! cover that drift on the `App` clock. The container blur (`filter: blur`) is precomputed in each orb
//! (`visuals::blur`): iced does not blur a layer, and a blur redone at each frame would cost too much. The drawing receives the elapsed
//! time, never a clock of its own: the bench renders any instant.

use super::blur::AMBIENT_WIDTH;
use super::state::{Layer, bezier_ease, crossfade_opacities};
use crate::theme::tokens::karaoke::{
  ORB_PRESENCE, ORBIT_CURVE, ORBS, Orb, OrbitFrame, VIGNETTE_TYPICAL,
};
use iced::widget::canvas::{self, Frame, Geometry, Image};
use iced::widget::image::{FilterMethod, Handle};
use iced::{Radians, Rectangle, Renderer, Size, Theme, Vector, mouse};

/// Keyframe of `orb` at `seconds` of animation. `ease-in-out infinite alternate`: the even iteration goes from 0 to 100 %, the odd one returns
/// from 100 to 0 %; the curve applies to each segment between two keyframes (CSS `@keyframes`), then `translate3d`, `scale` and
/// `rotate` interpolate term by term.
#[must_use]
pub fn orbit_pose(orb: &Orb, seconds: f32) -> OrbitFrame {
  let cycles = seconds.max(0.0) / orb.seconds;
  let iteration = cycles.floor();
  let phase = cycles - iteration;
  let progress = if iteration % 2.0 < 1.0 {
    phase
  } else {
    1.0 - phase
  };
  let (from, to, local) = if progress < 0.5 {
    (orb.frames[0], orb.frames[1], progress * 2.0)
  } else {
    (orb.frames[1], orb.frames[2], progress * 2.0 - 1.0)
  };
  let eased = bezier_ease(ORBIT_CURVE, local);
  let mix = |a: f32, b: f32| a + (b - a) * eased;
  OrbitFrame {
    x: mix(from.x, to.x),
    y: mix(from.y, to.y),
    scale: mix(from.scale, to.scale),
    degrees: mix(from.degrees, to.degrees),
  }
}

/// Background opacities during `tvk-in` and `tvk-out`. Riff composes the background (opaque flat fill, four orbs, vignette) then fades the result at
/// `fade` over the screen below: the share of the bottom is `1 - fade` everywhere and each background color weighs `fade` times its final weight.
/// iced has no group opacity: the layers each stack over the one below. To get the same weights we set each layer, from top to bottom,
/// so that `k * a * Π(1 - k' * a')` of the layers above equals `fade` times its final weight
/// `a * Π(1 - a')`. The local opacities `a` (blurred orbs, gradient vignette) vary with the place: we take their
/// typical value (`ORB_PRESENCE`, `VIGNETTE_TYPICAL`), so the effective opacity is exact for a typical pixel only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroupOpacity {
  /// Opaque flat fill under the orbs.
  pub base: f32,
  /// Factor on the opacity of each orb.
  pub orbs: [f32; 4],
  /// Factor on the opacity of the vignette.
  pub vignette: f32,
}

impl GroupOpacity {
  /// Background layers, from top to bottom: typical opacity at full group opacity.
  fn typical() -> [f32; 5] {
    [
      VIGNETTE_TYPICAL,
      ORBS[3].opacity * ORB_PRESENCE,
      ORBS[2].opacity * ORB_PRESENCE,
      ORBS[1].opacity * ORB_PRESENCE,
      ORBS[0].opacity * ORB_PRESENCE,
    ]
  }

  /// Opacities for the group opacity `fade` (1 at rest).
  #[must_use]
  pub fn at(fade: f32) -> Self {
    let fade = fade.clamp(0.0, 1.0);
    let typical = Self::typical();
    // `kept`: product of the transparencies of the layers already placed above, at full opacity then at the set opacity.
    let (mut full, mut set) = (1.0_f32, 1.0_f32);
    let mut factors = [0.0_f32; 5];
    for (factor, alpha) in factors.iter_mut().zip(typical) {
      *factor = (fade * full / set).clamp(0.0, 1.0);
      full *= 1.0 - alpha;
      set *= 1.0 - *factor * alpha;
    }
    Self {
      base: (fade * full / set).clamp(0.0, 1.0),
      orbs: [factors[4], factors[3], factors[2], factors[1]],
      vignette: factors[0],
    }
  }
}

/// Rank of the vignette among the background layers.
const SHADE_INDEX: usize = 4;

/// Image of an orb and its drawing opacity.
#[derive(Debug, Clone)]
struct Sprite {
  handle: Handle,
  opacity: f32,
}

/// The orbs of the moment: for each, the image that fades out (bottom) and the image shown (top) during the 600 ms fade at
/// cover change (`transition: background-image 600ms ease`, `styles.css:6333`).
#[derive(Debug, Clone)]
pub struct Orbs {
  sprites: [[Option<Sprite>; 2]; 4],
  seconds: f32,
  /// Height of the container in the output image, for the orbs at the page proportion.
  baked_height: Option<f32>,
}

impl Orbs {
  /// `layers`: the four orbs then the vignette, whose height gives that of the baked container. `factors`: factor of each orb
  /// on its opacity (`GroupOpacity`, during `tvk-in` and `tvk-out`).
  #[must_use]
  pub fn new(layers: &[Layer; 5], seconds: f32, factors: [f32; 4]) -> Self {
    let sprites = std::array::from_fn(|index| {
      Self::sprites_of(&layers[index], ORBS[index].opacity * factors[index])
    });
    let baked_height = layers[SHADE_INDEX]
      .current
      .as_ref()
      .and_then(|handle| match handle {
        Handle::Rgba { height, .. } => Some(*height as f32),
        _ => None,
      });
    Self {
      sprites,
      seconds,
      baked_height,
    }
  }

  /// Images of a layer: the old one (bottom) and the shown one (top) during the cover change fade, at `opacity`.
  fn sprites_of(layer: &Layer, opacity: f32) -> [Option<Sprite>; 2] {
    let sprite = |handle: &Handle, opacity: f32| {
      Some(Sprite {
        handle: handle.clone(),
        opacity,
      })
    };
    let Some(fading) = &layer.fade else {
      return [
        None,
        layer
          .current
          .as_ref()
          .and_then(|handle| sprite(handle, opacity)),
      ];
    };
    match (&fading.from, &layer.current) {
      (None, None) => [None, None],
      (Some(from), None) => [sprite(from, opacity * (1.0 - fading.progress)), None],
      (None, Some(current)) => [None, sprite(current, opacity * fading.progress)],
      (Some(from), Some(current)) => {
        let (below, top) = crossfade_opacities(opacity, fading.progress);
        [sprite(from, below), sprite(current, top)]
      }
    }
  }

  /// Nothing to draw: no orb has an image.
  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.sprites.iter().flatten().all(Option::is_none)
  }
}

/// A bilinear sample in straight alpha of an RGBA image, texel coordinates (texel center at `.5`), edges extended.
fn texel(pixels: &[u8], width: u32, height: u32, x: f32, y: f32) -> [f32; 4] {
  let (x, y) = (x - 0.5, y - 0.5);
  let (x0, y0) = (x.floor(), y.floor());
  let (fx, fy) = (x - x0, y - y0);
  let at = |dx: f32, dy: f32| {
    let column = (x0 + dx).clamp(0.0, width as f32 - 1.0) as usize;
    let row = (y0 + dy).clamp(0.0, height as f32 - 1.0) as usize;
    let start = (row * width as usize + column) * 4;
    [0, 1, 2, 3].map(|channel| f32::from(pixels[start + channel]))
  };
  let (a, b, c, d) = (at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0), at(1.0, 1.0));
  [0, 1, 2, 3].map(|channel| {
    let top = a[channel] + (b[channel] - a[channel]) * fx;
    let bottom = c[channel] + (d[channel] - c[channel]) * fx;
    top + (bottom - top) * fy
  })
}

impl Orbs {
  /// Background composed into a single image: the flat `base`, the orbs as `draw` places them, then the vignette `shade` stretched over
  /// `size`, sampled at the centers of `step` pixel cells (the background is blurred, without fine detail). This is the "bottom" of a
  /// group opacity: a single image drawn at `1 - opacity` over the group gives `group * opacity + bottom * (1 -
  /// opacity)` at each pixel, which stacked layers give only at a typical pixel (see `GroupOpacity`).
  #[must_use]
  pub fn flatten(&self, base: [u8; 3], shade: &Layer, size: Size, step: f32) -> Handle {
    let columns = (size.width / step).ceil().max(1.0) as u32;
    let rows = (size.height / step).ceil().max(1.0) as u32;
    let (cell_w, cell_h) = (size.width / columns as f32, size.height / rows as f32);
    let kx = size.width / AMBIENT_WIDTH as f32;
    let ky = self.baked_height.map_or(kx, |baked| size.height / baked);
    // For each orb image: center, scale, sine and cosine of the rotation, drawn size.
    struct Placed<'a> {
      centre: Vector,
      scale: f32,
      sin: f32,
      cos: f32,
      width: f32,
      height: f32,
      pixels: (&'a [u8], u32, u32),
      opacity: f32,
    }
    let mut placed = Vec::new();
    for (orb, sprites) in ORBS.iter().zip(&self.sprites) {
      let pose = orbit_pose(orb, self.seconds);
      let centre = Vector::new(
        (orb.left + orb.width / 2.0 + pose.x * orb.width) * size.width,
        (orb.top + orb.height / 2.0 + pose.y * orb.height) * size.height,
      );
      let (sin, cos) = pose.degrees.to_radians().sin_cos();
      for sprite in sprites.iter().flatten() {
        let Handle::Rgba {
          width,
          height,
          pixels,
          ..
        } = &sprite.handle
        else {
          continue;
        };
        placed.push(Placed {
          centre,
          scale: pose.scale,
          sin,
          cos,
          width: *width as f32 * kx,
          height: *height as f32 * ky,
          pixels: (pixels, *width, *height),
          opacity: sprite.opacity,
        });
      }
    }
    let shade = Self::sprites_of(shade, 1.0);
    let mut out = Vec::with_capacity((columns * rows * 4) as usize);
    for row in 0..rows {
      for column in 0..columns {
        let (x, y) = ((column as f32 + 0.5) * cell_w, (row as f32 + 0.5) * cell_h);
        let mut color = base.map(f32::from);
        let mut over = |sample: [f32; 3], alpha: f32| {
          for channel in 0..3 {
            color[channel] = sample[channel] * alpha + color[channel] * (1.0 - alpha);
          }
        };
        for orb in &placed {
          // Inverse of `translate`, `scale` then `rotate`.
          let (dx, dy) = (x - orb.centre.x, y - orb.centre.y);
          let u = (dx * orb.cos + dy * orb.sin) / orb.scale;
          let v = (-dx * orb.sin + dy * orb.cos) / orb.scale;
          if u.abs() >= orb.width / 2.0 || v.abs() >= orb.height / 2.0 {
            continue;
          }
          let (pixels, pw, ph) = orb.pixels;
          let [r, g, b, a] = texel(
            pixels,
            pw,
            ph,
            (u / orb.width + 0.5) * pw as f32,
            (v / orb.height + 0.5) * ph as f32,
          );
          over([r, g, b], a / 255.0 * orb.opacity);
        }
        for sprite in shade.iter().flatten() {
          let Handle::Rgba {
            width,
            height,
            pixels,
            ..
          } = &sprite.handle
          else {
            continue;
          };
          let [r, g, b, a] = texel(
            pixels,
            *width,
            *height,
            x / size.width * *width as f32,
            y / size.height * *height as f32,
          );
          over([r, g, b], a / 255.0 * sprite.opacity);
        }
        out.extend(color.map(|value| value.round().clamp(0.0, 255.0) as u8));
        out.push(255);
      }
    }
    Handle::from_rgba(columns, rows, out)
  }
}

impl<Message> canvas::Program<Message> for Orbs {
  type State = ();

  fn draw(
    &self,
    _state: &(),
    renderer: &Renderer,
    _theme: &Theme,
    bounds: Rectangle,
    _cursor: mouse::Cursor,
  ) -> Vec<Geometry> {
    let mut frame = Frame::new(renderer, bounds.size());
    let Size { width, height } = bounds.size();
    // The images are baked into the container of `AMBIENT_WIDTH` pixels over `baked_height`: they stretch up to the window.
    let (kx, ky) = (
      width / AMBIENT_WIDTH as f32,
      self
        .baked_height
        .map_or(width / AMBIENT_WIDTH as f32, |baked| height / baked),
    );
    for (orb, sprites) in ORBS.iter().zip(&self.sprites) {
      let pose = orbit_pose(orb, self.seconds);
      // `translate3d(x%, y%)`: shares of the orb size, outside the scale.
      let centre = Vector::new(
        (orb.left + orb.width / 2.0 + pose.x * orb.width) * width,
        (orb.top + orb.height / 2.0 + pose.y * orb.height) * height,
      );
      for sprite in sprites.iter().flatten() {
        let Handle::Rgba {
          width: pixels_w,
          height: pixels_h,
          ..
        } = &sprite.handle
        else {
          continue;
        };
        let (w, h) = (*pixels_w as f32 * kx, *pixels_h as f32 * ky);
        frame.with_save(|frame| {
          // `transform-origin` at the center: translation, scale then rotation, like `translate3d() scale() rotate()`.
          frame.translate(centre);
          frame.scale(pose.scale);
          frame.rotate(Radians(pose.degrees.to_radians()));
          frame.draw_image(
            Rectangle::new(iced::Point::new(-w / 2.0, -h / 2.0), Size::new(w, h)),
            Image::new(sprite.handle.clone())
              .opacity(sprite.opacity)
              .filter_method(FilterMethod::Linear),
          );
        });
      }
    }
    vec![frame.into_geometry()]
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
  }

  #[test]
  fn an_orbit_starts_on_its_first_keyframe() {
    for orb in &ORBS {
      assert_eq!(orbit_pose(orb, 0.0), orb.frames[0]);
    }
  }

  #[test]
  fn an_orbit_reaches_the_middle_keyframe_at_half_the_duration_and_the_last_at_the_end() {
    for orb in &ORBS {
      let half = orbit_pose(orb, orb.seconds / 2.0);
      let end = orbit_pose(orb, orb.seconds);
      assert!(close(half.x, orb.frames[1].x) && close(half.degrees, orb.frames[1].degrees));
      assert!(close(end.x, orb.frames[2].x) && close(end.scale, orb.frames[2].scale));
    }
  }

  #[test]
  fn the_curve_applies_to_each_segment_not_to_the_whole() {
    // `.b2`: 4 s, keyframes at 0, 2 and 4 s. At 1 s, half of the first segment: `ease-in-out` is 0.5 at the middle, so
    // half of the path; at 0.5 s, a quarter of the segment: much less than a quarter.
    let orb = &ORBS[1];
    let middle = orbit_pose(orb, 1.0);
    assert!(close(middle.x, orb.frames[1].x / 2.0), "{middle:?}");
    let early = orbit_pose(orb, 0.5);
    assert!(early.x.abs() < orb.frames[1].x.abs() * 0.25, "{early:?}");
    // At the middle of the second segment (3 s), the middle of the last two keyframes.
    let late = orbit_pose(orb, 3.0);
    assert!(
      close(late.y, f32::midpoint(orb.frames[1].y, orb.frames[2].y)),
      "{late:?}"
    );
  }

  #[test]
  fn the_alternate_direction_comes_back_on_the_next_iteration() {
    let orb = &ORBS[2];
    // The second cycle of `.b3` (6 s) returns to the first keyframe: 7.5 s and 4.5 s are symmetric.
    let back = orbit_pose(orb, 6.0 + 1.5);
    let forward = orbit_pose(orb, 6.0 - 1.5);
    assert!(
      close(back.x, forward.x) && close(back.scale, forward.scale),
      "{back:?} {forward:?}"
    );
    assert!(
      close(orbit_pose(orb, 12.0).x, 0.0),
      "two cycles: back to the start"
    );
    let third = orbit_pose(orb, 12.0 + 1.5);
    let first = orbit_pose(orb, 1.5);
    assert!(close(third.x, first.x));
  }

  #[test]
  fn the_group_opacity_is_full_at_rest_and_empty_before_the_start() {
    let rest = GroupOpacity::at(1.0);
    assert!(close(rest.base, 1.0) && close(rest.vignette, 1.0));
    assert!(rest.orbs.iter().all(|factor| close(*factor, 1.0)));
    let start = GroupOpacity::at(0.0);
    assert!(close(start.base, 0.0) && close(start.vignette, 0.0));
    assert!(start.orbs.iter().all(|factor| close(*factor, 0.0)));
  }

  #[test]
  fn what_shows_through_the_background_is_one_minus_the_group_opacity() {
    // Typical pixel: the bottom share is the product of the transparencies of all the layers, as in Riff where the group fades
    // at `fade` over the screen below (and not at `(1 - fade)^2` with two opaque fills).
    let typical = GroupOpacity::typical();
    for fade in [0.1, 0.25, 0.5, 0.75, 0.9] {
      let group = GroupOpacity::at(fade);
      let factors = [
        group.vignette,
        group.orbs[3],
        group.orbs[2],
        group.orbs[1],
        group.orbs[0],
      ];
      let through = factors
        .iter()
        .zip(typical)
        .fold(1.0 - group.base, |share, (factor, alpha)| {
          share * (1.0 - factor * alpha)
        });
      assert!((through - (1.0 - fade)).abs() < 1e-3, "{fade}: {through}");
    }
  }

  #[test]
  fn the_group_opacity_grows_with_the_fade() {
    let mut previous = GroupOpacity::at(0.0);
    for step in 1..=20 {
      let group = GroupOpacity::at(step as f32 / 20.0);
      assert!(group.base >= previous.base - 1e-6, "{step}");
      assert!(group.vignette >= previous.vignette - 1e-6, "{step}");
      previous = group;
    }
  }

  fn pixel(handle: &Handle, width: u32, x: u32, y: u32) -> [u8; 4] {
    let Handle::Rgba { pixels, .. } = handle else {
      panic!("expected RGBA image");
    };
    let start = ((y * width + x) * 4) as usize;
    [
      pixels[start],
      pixels[start + 1],
      pixels[start + 2],
      pixels[start + 3],
    ]
  }

  #[test]
  fn the_flat_background_is_the_base_where_nothing_is_drawn() {
    let layers = <[Layer; 5]>::default();
    let flat = Orbs::new(&layers, 0.0, [1.0; 4]).flatten(
      [100, 50, 20],
      &layers[4],
      Size::new(64.0, 32.0),
      8.0,
    );
    let Handle::Rgba { width, height, .. } = &flat else {
      panic!("expected RGBA image");
    };
    assert_eq!((*width, *height), (8, 4));
    assert_eq!(pixel(&flat, 8, 3, 2), [100, 50, 20, 255]);
  }

  #[test]
  fn the_flat_background_composes_an_orb_then_the_vignette_like_the_layers_do() {
    let mut layers = <[Layer; 5]>::default();
    // An opaque red orb of 100 x 100 texels, the vignette in black at 50 % (straight alpha).
    layers[0].current = Some(Handle::from_rgba(
      100,
      100,
      [255, 0, 0, 255].repeat(100 * 100),
    ));
    layers[4].current = Some(Handle::from_rgba(1, 1, vec![0, 0, 0, 128]));
    let size = Size::new(256.0, 256.0);
    let flat = Orbs::new(&layers, 0.0, [1.0; 4]).flatten([100, 50, 20], &layers[4], size, 1.0);
    // Center of `.b1` at the start: `(left + width / 2) * width`, `(top + height / 2) * height`, i.e. (53.76 ; 43.52).
    let orb = 0.67_f32;
    let shade = 128.0 / 255.0;
    let expected = |base: f32, orb_color: f32| {
      ((orb_color * orb + base * (1.0 - orb)) * (1.0 - shade)).round() as u8
    };
    assert_eq!(
      pixel(&flat, 256, 53, 43),
      [
        expected(100.0, 255.0),
        expected(50.0, 0.0),
        expected(20.0, 0.0),
        255
      ]
    );
    // Far from the orb: only the vignette over the flat fill.
    assert_eq!(pixel(&flat, 256, 200, 200), [50, 25, 10, 255]);
  }

  #[test]
  fn no_image_means_nothing_to_draw() {
    let layers = <[Layer; 5]>::default();
    assert!(Orbs::new(&layers, 0.0, [1.0; 4]).is_empty());
  }
}
