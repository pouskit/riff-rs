//! Riff's `.g-spinner`: circle of radius 20 in a 48 viewBox that rotates in 1.4 s (`g-rot`) while its arc
//! stretches then shrinks (`g-dash`, `styles.css:6248-6251`). The elapsed time comes from `App`'s clock: the view is
//! pure and the render bench can freeze it at a given instant.

use crate::theme::tokens::g_spinner as tokens;
use crate::visuals::state::bezier_ease;
use iced::widget::canvas::{self, Frame, Geometry, LineCap, Path, Stroke};
use iced::{Color, Element, Point, Radians, Rectangle, Renderer, Theme, Vector, mouse};
use std::f32::consts::TAU;
use std::time::Duration;

/// Progress (0 to 1) within the 1.4 s period.
#[must_use]
pub fn progress(elapsed: Duration) -> f32 {
  let period = Duration::from_millis(tokens::PERIOD_MS);
  (elapsed.as_secs_f32() % period.as_secs_f32()) / period.as_secs_f32()
}

/// `(stroke-dasharray, stroke-dashoffset)` of `g-dash` at progress `t`: the `ease-in-out` curve applies to each of the two
/// intervals (`0 % -> 50 %` then `50 % -> 100 %`), as for a `@keyframes` rule.
#[must_use]
pub fn dash(t: f32) -> (f32, f32) {
  if t < 0.5 {
    let e = bezier_ease(tokens::DASH_CURVE, t * 2.0);
    (
      tokens::DASH_START + (tokens::DASH_END - tokens::DASH_START) * e,
      tokens::OFFSET_MID * e,
    )
  } else {
    let e = bezier_ease(tokens::DASH_CURVE, (t - 0.5) * 2.0);
    (
      tokens::DASH_END,
      tokens::OFFSET_MID + (tokens::OFFSET_END - tokens::OFFSET_MID) * e,
    )
  }
}

/// Draws the spinner in `frame`, centered at `center`, in a box of `side` pixels (the 48 viewBox is scaled to it).
///
/// The SVG dash (`stroke-dasharray` of `dash` units, offset by `-stroke-dashoffset`) is an arc of the circle: drawn as is,
/// cut at the end of the circle as SVG does (the pattern does not loop). iced's `LineDash` does not fit: its offset is an
/// interval index, not a distance, and `dashed()` (`iced_wgpu-0.14.0/src/geometry.rs:743`) joins each dash's ends
/// with a chord instead of following the curve (seen on render: a straight line in place of the 3/4 circle).
///
/// `pen` multiplies the stroke width: iced does not follow it when the `Frame` is scaled (1 without transform).
pub fn draw(
  frame: &mut Frame,
  center: Point,
  side: f32,
  color: Color,
  elapsed: Duration,
  pen: f32,
) {
  let scale = side / tokens::VIEW_BOX;
  let t = progress(elapsed);
  let (len, offset) = dash(t);
  let circumference = TAU * tokens::RADIUS;
  let start = -offset;
  let len = len.min(circumference - start);
  if len <= 0.0 {
    return;
  }
  let arc = Path::new(|path| {
    path.arc(canvas::path::Arc {
      center: Point::ORIGIN,
      radius: tokens::RADIUS * scale,
      start_angle: Radians(0.0),
      end_angle: Radians(len / tokens::RADIUS),
    });
  });
  frame.with_save(|frame| {
    frame.translate(Vector::new(center.x, center.y));
    // `g-rot` (linear), then the start of the arc on the circle, which starts at 3 o'clock and turns clockwise.
    frame.rotate(Radians(t * TAU + start / tokens::RADIUS));
    frame.stroke(
      &arc,
      Stroke::default()
        .with_color(color)
        .with_width(tokens::STROKE * scale * pen)
        .with_line_cap(LineCap::Round),
    );
  });
}

struct GSpinner {
  color: Color,
  elapsed: Duration,
}

impl<Message> canvas::Program<Message> for GSpinner {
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
    let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
    draw(
      &mut frame,
      center,
      bounds.width,
      self.color,
      self.elapsed,
      1.0,
    );
    vec![frame.into_geometry()]
  }
}

/// `.g-spinner` of `side` pixels, in `color`, at elapsed time `elapsed`.
pub fn g_spinner<'a, Message: 'a>(
  side: f32,
  color: Color,
  elapsed: Duration,
) -> Element<'a, Message> {
  canvas::Canvas::new(GSpinner { color, elapsed })
    .width(side)
    .height(side)
    .into()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.05
  }

  #[test]
  fn the_dash_follows_the_keyframes() {
    assert_eq!(dash(0.0), (1.0, 0.0));
    let (len, offset) = dash(0.5);
    assert!(close(len, 90.0) && close(offset, -35.0), "{len} {offset}");
    let (len, offset) = dash(0.999_999);
    assert!(close(len, 90.0) && close(offset, -124.0), "{len} {offset}");
  }

  #[test]
  fn each_interval_is_eased_separately() {
    // `ease-in-out` is 0.5 at the middle of each interval: 25 % and 75 % of the period.
    let (len, offset) = dash(0.25);
    assert!(close(len, 45.5) && close(offset, -17.5), "{len} {offset}");
    let (len, offset) = dash(0.75);
    assert!(close(len, 90.0) && close(offset, -79.5), "{len} {offset}");
  }

  #[test]
  fn the_dash_matches_the_measured_samples() {
    // `03b-toast-spinner/samples.json`: animation start at 63.5 ms (middle of `g-dash` at 763.5 ms: 90, -35.006).
    let at = |sample_ms: f32| {
      dash(progress(Duration::from_secs_f32(
        (sample_ms - 63.5) / 1000.0,
      )))
    };
    let (len, offset) = at(700.9);
    assert!(
      (len - 88.79).abs() < 0.8 && (offset + 34.52).abs() < 0.4,
      "{len} {offset}"
    );
    let (len, offset) = at(1042.7);
    assert!(
      (len - 90.0).abs() < 0.01 && (offset + 65.24).abs() < 2.0,
      "{len} {offset}"
    );
    let (len, offset) = at(1284.4);
    assert!(
      (len - 90.0).abs() < 0.01 && (offset + 112.5).abs() < 2.0,
      "{len} {offset}"
    );
  }

  #[test]
  fn the_period_wraps_at_1400_ms() {
    assert!(close(progress(Duration::from_millis(350)), 0.25));
    assert!(close(progress(Duration::from_millis(1750)), 0.25));
    assert!(progress(Duration::ZERO).abs() < f32::EPSILON);
  }
}
