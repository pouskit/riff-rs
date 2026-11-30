//! `rippleOut` ripple of a button (`styles.css:7502-7504`, `app.js:2622-2638`) and press and hover messages of the [`Focus`] widget.
//!
//! iced 0.14 only clips to rectangles and blurs nothing: the rounded clip of `.ripple-host` (`overflow: hidden` with
//! `border-radius: inherit`) is done in geometry, by the exact intersection of the disc and the rounded rectangle, and the
//! `blur(2px)` of the disc by five concentric discs, each carrying a fifth of the opacity (quantiles of a normal law).
//!
//! [`Focus`]: super::focus::Focus

use super::hover::Hover;
use crate::motion::{self, ControlKey, RipplePose};
use crate::theme::tokens::touch as tokens;
use crate::ui::UiMessage;
use iced::advanced::graphics::geometry;
use iced::advanced::renderer;
use iced::widget::canvas::{Fill, Path};
use iced::{Color, Point, Rectangle, Size, Theme, Vector};

/// Sides of a disc's polygon: the arc's sagitta stays under 0.01 px for a radius of 100 px.
const CIRCLE_SIDES: usize = 64;
/// Sides of a rounded corner's arc.
const CORNER_SIDES: usize = 12;

/// What `Focus` publishes and draws for a button: hover, press with click point, release, ripples in progress.
pub struct Touch<'a, Message> {
  pub(crate) hover: Option<Hover<'a, Message>>,
  pub(crate) press: Box<dyn Fn(Point, Size) -> Message + 'a>,
  pub(crate) release: Message,
  pub(crate) ripples: Vec<RipplePose>,
  /// The button's `currentColor` (`styles.css:7503`).
  pub(crate) color: Box<dyn Fn(&Theme) -> Color + 'a>,
  /// Current corner radius of the button: that of `border-radius: inherit`.
  pub(crate) radius: f32,
}

/// Message able to carry a [`UiMessage`]: the application's. The others (title bar actions) have neither animated hover
/// nor ripple.
pub trait Touchable: Clone + Sized {
  fn from_ui(message: UiMessage) -> Option<Self>;
}

impl Touchable for crate::app::Message {
  fn from_ui(message: UiMessage) -> Option<Self> {
    Some(Self::Ui(message))
  }
}

impl Touchable for crate::window::Action {
  fn from_ui(_: UiMessage) -> Option<Self> {
    None
  }
}

impl<'a, Message: Touchable + 'a> Touch<'a, Message> {
  /// Press and ripple of `key`; the animated hover is added by [`Touch::hover`]. `None` for a message that does not carry `UiMessage`.
  #[must_use]
  pub fn new(key: ControlKey, color: impl Fn(&Theme) -> Color + 'a, radius: f32) -> Option<Self> {
    let release = Message::from_ui(UiMessage::Touch(key, None))?;
    let fallback = release.clone();
    Some(Self {
      hover: None,
      press: Box::new(move |origin, size| {
        Message::from_ui(UiMessage::Touch(key, Some((origin, size))))
          .unwrap_or_else(|| fallback.clone())
      }),
      release,
      ripples: motion::view_ripples(key),
      color: Box::new(color),
      radius,
    })
  }

  /// Animated hover of `key`: background, `--hl` layer and radius (`styles.css:7505-7524`).
  #[must_use]
  pub fn hover(mut self, key: ControlKey) -> Self {
    let fallback = self.release.clone();
    self.hover = Some(Hover {
      key,
      send: Box::new(move |message| Message::from_ui(message).unwrap_or_else(|| fallback.clone())),
    });
    self
  }
}

/// Opacity share of each stacked disc so that their composition gives `alpha` inside.
fn layer_alpha(alpha: f32) -> f32 {
  1.0 - (1.0 - alpha).powf(1.0 / tokens::RIPPLE_EDGE.len() as f32)
}

/// Radii of the stacked discs for a disc of radius `radius`: the blurred edge (standard deviation `RIPPLE_BLUR`) is stepped in five steps.
fn layer_radii(radius: f32) -> impl Iterator<Item = f32> {
  tokens::RIPPLE_EDGE
    .into_iter()
    .map(move |offset| radius + offset * tokens::RIPPLE_BLUR)
    .filter(|radius| *radius > 0.0)
}

fn circle_polygon(center: Point, radius: f32) -> Vec<Point> {
  (0..CIRCLE_SIDES)
    .map(|side| {
      let angle = std::f32::consts::TAU * side as f32 / CIRCLE_SIDES as f32;
      Point::new(
        center.x + radius * angle.cos(),
        center.y + radius * angle.sin(),
      )
    })
    .collect()
}

/// Outline of `[0, size]` at corners of radius `radius` (capped at half the short side, as in CSS).
fn rounded_polygon(size: Size, radius: f32) -> Vec<Point> {
  let radius = radius.min(size.width.min(size.height) / 2.0).max(0.0);
  if radius < 0.25 {
    return vec![
      Point::new(0.0, 0.0),
      Point::new(size.width, 0.0),
      Point::new(size.width, size.height),
      Point::new(0.0, size.height),
    ];
  }
  // Centers of the four arcs, in the order top left, top right, bottom right, bottom left, and each start angle.
  let corners = [
    (Point::new(radius, radius), std::f32::consts::PI),
    (
      Point::new(size.width - radius, radius),
      1.5 * std::f32::consts::PI,
    ),
    (Point::new(size.width - radius, size.height - radius), 0.0),
    (
      Point::new(radius, size.height - radius),
      0.5 * std::f32::consts::PI,
    ),
  ];
  let mut points = Vec::with_capacity(4 * (CORNER_SIDES + 1));
  for (center, start) in corners {
    for step in 0..=CORNER_SIDES {
      let angle = start + std::f32::consts::FRAC_PI_2 * step as f32 / CORNER_SIDES as f32;
      points.push(Point::new(
        center.x + radius * angle.cos(),
        center.y + radius * angle.sin(),
      ));
    }
  }
  // A pill makes the end of one arc coincide with the start of the next: zero-length edges would skew the side test.
  points.dedup_by(|a, b| (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3);
  if points.len() > 1
    && (points[0].x - points[points.len() - 1].x).abs() < 1e-3
    && (points[0].y - points[points.len() - 1].y).abs() < 1e-3
  {
    points.pop();
  }
  points
}

fn signed_area(polygon: &[Point]) -> f32 {
  polygon
    .iter()
    .zip(polygon.iter().cycle().skip(1))
    .map(|(a, b)| a.x * b.y - b.x * a.y)
    .sum::<f32>()
    / 2.0
}

/// Intersection of `subject` with the convex polygon `clip` (Sutherland-Hodgman).
fn clip_polygon(subject: &[Point], clip: &[Point]) -> Vec<Point> {
  let sign = signed_area(clip).signum();
  let mut output = subject.to_vec();
  for (index, a) in clip.iter().enumerate() {
    let b = clip[(index + 1) % clip.len()];
    let side = |p: Point| ((b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)) * sign;
    let input = std::mem::take(&mut output);
    let Some(mut previous) = input.last().copied() else {
      break;
    };
    for current in input {
      let (inside_now, inside_before) = (side(current) >= 0.0, side(previous) >= 0.0);
      if inside_now != inside_before {
        let (from, to) = (side(previous), side(current));
        let t = from / (from - to);
        output.push(Point::new(
          previous.x + t * (current.x - previous.x),
          previous.y + t * (current.y - previous.y),
        ));
      }
      if inside_now {
        output.push(current);
      }
      previous = current;
    }
  }
  output
}

/// Area of `polygon`, for the tests.
#[cfg(test)]
fn area(polygon: &[Point]) -> f32 {
  signed_area(polygon).abs()
}

/// Outlines (button coordinates) of a ripple's discs, clipped to the button's rounded rectangle, from smallest to largest.
fn ripple_shapes(pose: &RipplePose, size: Size, radius: f32) -> Vec<Vec<Point>> {
  let clip = rounded_polygon(size, radius);
  layer_radii(pose.radius)
    .map(|layer| clip_polygon(&circle_polygon(pose.origin, layer), &clip))
    .filter(|shape| shape.len() >= 3)
    .collect()
}

/// Draws the ripples in `bounds`, above the button's content.
pub fn draw_ripples<Renderer>(
  renderer: &mut Renderer,
  bounds: Rectangle,
  touch: &Touch<'_, impl Sized>,
  theme: &Theme,
) where
  Renderer: renderer::Renderer + geometry::Renderer,
{
  let visible: Vec<&RipplePose> = touch
    .ripples
    .iter()
    .filter(|pose| pose.alpha > 0.0005 && pose.radius > 0.0)
    .collect();
  if visible.is_empty() || bounds.width < 1.0 || bounds.height < 1.0 {
    return;
  }
  let color = (touch.color)(theme);
  let shapes: Vec<(Color, Vec<Point>)> = visible
    .into_iter()
    .flat_map(|pose| {
      let tint = color.scale_alpha(layer_alpha(pose.alpha));
      ripple_shapes(pose, bounds.size(), touch.radius)
        .into_iter()
        .map(move |shape| (tint, shape))
    })
    .collect();
  // Discs entirely outside the button: nothing to draw, so no layer.
  if shapes.is_empty() {
    return;
  }
  let mut frame = geometry::Frame::new(renderer, bounds.size());
  for (tint, shape) in shapes {
    let path = Path::new(|builder| {
      builder.move_to(shape[0]);
      for point in &shape[1..] {
        builder.line_to(*point);
      }
      builder.close();
    });
    frame.fill(&path, Fill::from(tint));
  }
  // `.ripple-host` is the button's last child (`app.js:2630`): the ripple is painted over the label and icon. iced paints the
  // text after the geometry of the same layer, so the ripple has its own layer; it is opened only if a ripple is visible (rule 8:
  // never an empty layer), and its frame overflows by 1 px so the clip's rounding does not trim the softened edge.
  renderer.with_layer(bounds.expand(1.0), |renderer| {
    renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
      renderer.draw_geometry(frame.into_geometry());
    });
  });
}

#[cfg(test)]
mod tests {
  use super::*;

  const BOX: Size = Size::new(100.0, 36.0);

  fn near(a: f32, b: f32, tolerance: f32) -> bool {
    (a - b).abs() <= tolerance
  }

  #[test]
  fn the_rounded_polygon_has_the_area_of_a_rounded_rectangle() {
    // The inscribed polygon loses 0.3 % of the arc: the tolerance is 3 px² out of 3,500.
    let radius = 10.0_f32;
    let exact = BOX.width * BOX.height - (4.0 - std::f32::consts::PI) * radius * radius;
    assert!(near(area(&rounded_polygon(BOX, radius)), exact, 3.0));
    // CSS caps the radius at half the short side: 28 px on 36 px of height gives a pill of radius 18.
    let pill = BOX.width * BOX.height - (4.0 - std::f32::consts::PI) * 18.0 * 18.0;
    assert!(near(area(&rounded_polygon(BOX, 28.0)), pill, 3.0));
    assert!(near(
      area(&rounded_polygon(BOX, 0.0)),
      BOX.width * BOX.height,
      1e-3
    ));
  }

  #[test]
  fn a_disc_inside_the_button_is_not_cut() {
    let disc = circle_polygon(Point::new(50.0, 18.0), 10.0);
    let clipped = clip_polygon(&disc, &rounded_polygon(BOX, 18.0));
    assert!(near(area(&clipped), area(&disc), 1e-2));
  }

  #[test]
  fn a_disc_covering_the_button_becomes_the_rounded_rectangle() {
    let disc = circle_polygon(Point::new(50.0, 18.0), 400.0);
    let clip = rounded_polygon(BOX, 18.0);
    let clipped = clip_polygon(&disc, &clip);
    assert!(near(area(&clipped), area(&clip), 0.5));
  }

  #[test]
  fn the_cut_follows_the_corner_arc_where_a_square_clip_would_spill() {
    // Disc of radius 30 placed in the top left corner (click 4 px from the edges): a rectangular clip would keep the square corner.
    let radius = 18.0;
    let disc = circle_polygon(Point::new(4.0, 4.0), 30.0);
    let rounded = area(&clip_polygon(&disc, &rounded_polygon(BOX, radius)));
    let square = area(&clip_polygon(&disc, &rounded_polygon(BOX, 0.0)));
    // The square corner of side `radius` exceeds the arc by `radius^2 (1 - pi/4)`: the gap a rectangular clip would have left.
    let corner = radius * radius * (1.0 - std::f32::consts::FRAC_PI_4);
    assert!(
      square - rounded > 0.8 * corner,
      "{square} {rounded} {corner}"
    );
  }

  #[test]
  fn five_layers_compose_to_the_requested_opacity() {
    let alpha = 0.16;
    let layer = layer_alpha(alpha);
    let composite = 1.0 - (1.0 - layer).powi(5);
    assert!(near(composite, alpha, 1e-6));
  }

  #[test]
  fn the_blurred_edge_spans_the_gaussian_quantiles() {
    let radii: Vec<f32> = layer_radii(20.0).collect();
    assert_eq!(radii.len(), 5);
    assert!(near(radii[2], 20.0, 1e-6));
    assert!(near(
      radii[4] - radii[0],
      2.0 * 1.2816 * tokens::RIPPLE_BLUR,
      1e-4
    ));
    // A disc smaller than the blur loses the steps of negative radius.
    assert!(layer_radii(0.5).count() < 5);
    assert_eq!(layer_radii(0.0).count(), 2);
  }
}
