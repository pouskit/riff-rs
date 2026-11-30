//! View that opens (`m3ContainerOpen`, `styles.css:1009-1011`): translation and scale around the top center (`transform-origin:
//! center top`, `styles.css:995`), content clipped to the screen area. iced has no group opacity: the fade is a veil of the
//! background color, drawn on top with the remaining opacity, exact on a plain background (see `App::view`).
//! At rest (`pose` is `None`), the content is drawn as is, without layer or transform.
//! `pop`: variant for modal windows (settings card, `transform: scale() translateY()` around the center): origin at the
//! center and a rounded veil drawn in the transformed frame, on the card only.

use crate::motion::ViewPose;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{self, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, overlay};
use iced::{Color, Element, Event, Length, Rectangle, Size, Transformation, Vector, mouse};

pub struct ViewTransition<'a, Message, Theme, Renderer> {
  content: Element<'a, Message, Theme, Renderer>,
  pose: Option<ViewPose>,
  /// Background color under the view, for the fade; `None` if the background is not plain (image, halo).
  veil: Option<Color>,
  /// Origin at the center and rounded veil of this radius in the transformed frame; `None`: full veil.
  pop_radius: Option<f32>,
  /// Origin at the center of the area instead of the top center (default `transform-origin`).
  centered: bool,
  /// `translateX` applied before the scale, in screen pixels.
  shift_x: f32,
  /// False: the content is drawn but receives no event (`pointer-events: none`).
  interactive: bool,
  /// Height added below the clip area: the content translated downward overflows `bounds` (no `overflow` in CSS).
  spill: f32,
  /// `clip-path: inset(0 -side bottom -side)`: only the `visible` share of `height + below` is drawn from the top.
  reveal: Option<Reveal>,
  /// Transparent margin on each side of `bounds` (joins that overflow the panel): neither the clip nor the veil counts it.
  margin: f32,
}

/// Clip that unrolls from top to bottom, in the content's frame (it follows its transform).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Reveal {
  visible: f32,
  side: f32,
  below: f32,
}

impl Reveal {
  /// Visible height from the top: `visible * (height + below)`.
  fn shown_height(&self, height: f32) -> f32 {
    (height + self.below) * self.visible.clamp(0.0, 1.0)
  }
}

/// Wraps `content`; without `pose`, the wrapper is transparent for rendering and events.
pub fn view_transition<'a, Message, Theme, Renderer>(
  content: impl Into<Element<'a, Message, Theme, Renderer>>,
  pose: Option<ViewPose>,
  veil: Option<Color>,
) -> ViewTransition<'a, Message, Theme, Renderer> {
  ViewTransition {
    content: content.into(),
    pose,
    veil,
    pop_radius: None,
    centered: false,
    shift_x: 0.0,
    interactive: true,
    spill: 0.0,
    reveal: None,
    margin: 0.0,
  }
}

impl<Message, Theme, Renderer> ViewTransition<'_, Message, Theme, Renderer> {
  /// Modal window: transform around the center, veil with `radius` rounded corners.
  #[must_use]
  pub fn pop(mut self, radius: f32) -> Self {
    self.pop_radius = Some(radius);
    self
  }

  /// Origin at the center of the area (`transform-origin: 50% 50%`).
  #[must_use]
  pub fn centered(mut self) -> Self {
    self.centered = true;
    self
  }

  /// `translateX` in screen pixels, applied before the scale.
  #[must_use]
  pub fn shift_x(mut self, shift_x: f32) -> Self {
    self.shift_x = shift_x;
    self
  }

  /// Clip enlarged by `spill` screen pixels downward.
  #[must_use]
  pub fn spill(mut self, spill: f32) -> Self {
    self.spill = spill;
    self
  }

  /// `inset(0 -side bottom -side)` clip of a `clip-path` transition: the visible height, from the top of the content, is
  /// `visible * (height + below)`, and the clip follows the transform. The veil covers only this area.
  #[must_use]
  pub fn reveal(mut self, visible: f32, side: f32, below: f32) -> Self {
    self.reveal = Some(Reveal {
      visible,
      side,
      below,
    });
    self
  }

  /// The content overflows by `margin` pixels on each side of the box that is clipped and veiled: `inset(.. -side ..)` is measured
  /// from this box, not from the margin.
  #[must_use]
  pub fn margin(mut self, margin: f32) -> Self {
    self.margin = margin;
    self
  }

  /// Non-interactive: the content receives neither event nor cursor.
  #[must_use]
  pub fn interactive(mut self, interactive: bool) -> Self {
    self.interactive = interactive;
    self
  }

  /// Content transform: origin at the top center of `bounds`, or at the center with `centered` or `pop`.
  fn transformation(&self, pose: ViewPose, bounds: Rectangle) -> Transformation {
    let origin = (
      bounds.x + bounds.width / 2.0,
      if self.centered || self.pop_radius.is_some() {
        bounds.y + bounds.height / 2.0
      } else {
        bounds.y
      },
    );
    Transformation::translate(origin.0 + self.shift_x, origin.1 + pose.offset_y)
      * Transformation::scale(pose.scale)
      * Transformation::translate(-origin.0, -origin.1)
  }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
  for ViewTransition<'_, Message, Theme, Renderer>
where
  Renderer: iced::advanced::Renderer,
{
  fn tag(&self) -> tree::Tag {
    self.content.as_widget().tag()
  }

  fn state(&self) -> tree::State {
    self.content.as_widget().state()
  }

  fn children(&self) -> Vec<Tree> {
    self.content.as_widget().children()
  }

  fn diff(&self, tree: &mut Tree) {
    self.content.as_widget().diff(tree);
  }

  fn size(&self) -> Size<Length> {
    self.content.as_widget().size()
  }

  fn size_hint(&self) -> Size<Length> {
    self.content.as_widget().size_hint()
  }

  fn layout(
    &mut self,
    tree: &mut Tree,
    renderer: &Renderer,
    limits: &layout::Limits,
  ) -> layout::Node {
    self.content.as_widget_mut().layout(tree, renderer, limits)
  }

  fn update(
    &mut self,
    tree: &mut Tree,
    event: &Event,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    renderer: &Renderer,
    clipboard: &mut dyn Clipboard,
    shell: &mut Shell<'_, Message>,
    viewport: &Rectangle,
  ) {
    if !self.interactive {
      return;
    }
    let Some(pose) = self.pose else {
      self.content.as_widget_mut().update(
        tree, event, layout, cursor, renderer, clipboard, shell, viewport,
      );
      return;
    };
    let inverse = self.transformation(pose, layout.bounds()).inverse();
    self.content.as_widget_mut().update(
      tree,
      event,
      layout,
      cursor * inverse,
      renderer,
      clipboard,
      shell,
      &(*viewport * inverse),
    );
  }

  fn draw(
    &self,
    tree: &Tree,
    renderer: &mut Renderer,
    theme: &Theme,
    style: &renderer::Style,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    viewport: &Rectangle,
  ) {
    let Some(pose) = self.pose else {
      self
        .content
        .as_widget()
        .draw(tree, renderer, theme, style, layout, cursor, viewport);
      return;
    };
    let bounds = layout.bounds();
    let transformation = self.transformation(pose, bounds);
    let inverse = transformation.inverse();
    // The horizontal slide leaves `bounds`: the clip widens by as much on each side.
    let local_clip = self.reveal.map(|reveal| Rectangle {
      x: bounds.x + self.margin - reveal.side,
      width: bounds.width - 2.0 * self.margin + 2.0 * reveal.side,
      height: reveal.shown_height(bounds.height),
      ..bounds
    });
    // Child layers (scrolling, borders) do not intersect with this one: the clip is their visible area too.
    let content_viewport = match local_clip {
      Some(local) => local.intersection(&(*viewport * inverse)),
      None => Some(*viewport * inverse),
    };
    let Some(content_viewport) = content_viewport else {
      return;
    };
    let clip = match local_clip {
      Some(local) => local * transformation,
      None => Rectangle {
        x: bounds.x - self.shift_x.abs(),
        width: bounds.width + 2.0 * self.shift_x.abs(),
        height: bounds.height + self.spill,
        ..bounds
      },
    };
    let Some(clip) = clip.intersection(viewport) else {
      return;
    };
    renderer.with_layer(clip, |renderer| {
      renderer.with_transformation(transformation, |renderer| {
        self.content.as_widget().draw(
          tree,
          renderer,
          theme,
          style,
          layout,
          cursor * inverse,
          &content_viewport,
        );
        if let (Some(radius), Some(veil)) = (self.pop_radius, self.veil)
          && pose.opacity < 1.0
        {
          // New layer: within one layer, quads pass under the text.
          let Some(veil_bounds) = bounds.intersection(&(*viewport * inverse)) else {
            return;
          };
          renderer.with_layer(veil_bounds, |renderer| {
            renderer.fill_quad(
              Quad {
                bounds,
                border: iced::border::rounded(radius),
                ..Quad::default()
              },
              Color {
                a: 1.0 - pose.opacity,
                ..veil
              },
            );
          });
        }
      });
    });
    if self.pop_radius.is_none()
      && let Some(veil) = self.veil
      && pose.opacity < 1.0
    {
      // New layer: within one layer, quads pass under the text.
      // Under a clip, the veil covers the uncovered box and nothing of the margins or of the clip's overflow.
      let veil_area = match self.reveal {
        Some(reveal) => {
          Rectangle {
            x: bounds.x + self.margin,
            width: bounds.width - 2.0 * self.margin,
            height: bounds.height.min(reveal.shown_height(bounds.height)),
            ..bounds
          } * transformation
        }
        None => bounds,
      };
      let Some(veil_bounds) = veil_area.intersection(viewport) else {
        return;
      };
      renderer.with_layer(veil_bounds, |renderer| {
        renderer.fill_quad(
          Quad {
            bounds: veil_area,
            ..Quad::default()
          },
          Color {
            a: 1.0 - pose.opacity,
            ..veil
          },
        );
      });
    }
  }

  fn mouse_interaction(
    &self,
    tree: &Tree,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    viewport: &Rectangle,
    renderer: &Renderer,
  ) -> mouse::Interaction {
    if !self.interactive {
      return mouse::Interaction::default();
    }
    let Some(pose) = self.pose else {
      return self
        .content
        .as_widget()
        .mouse_interaction(tree, layout, cursor, viewport, renderer);
    };
    let inverse = self.transformation(pose, layout.bounds()).inverse();
    self.content.as_widget().mouse_interaction(
      tree,
      layout,
      cursor * inverse,
      &(*viewport * inverse),
      renderer,
    )
  }

  fn operate(
    &mut self,
    tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
    operation: &mut dyn widget::Operation,
  ) {
    self
      .content
      .as_widget_mut()
      .operate(tree, layout, renderer, operation);
  }

  fn overlay<'a>(
    &'a mut self,
    tree: &'a mut Tree,
    layout: Layout<'a>,
    renderer: &Renderer,
    viewport: &Rectangle,
    translation: Vector,
  ) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
    self
      .content
      .as_widget_mut()
      .overlay(tree, layout, renderer, viewport, translation)
  }
}

impl<'a, Message, Theme, Renderer> From<ViewTransition<'a, Message, Theme, Renderer>>
  for Element<'a, Message, Theme, Renderer>
where
  Message: 'a,
  Theme: 'a,
  Renderer: iced::advanced::Renderer + 'a,
{
  fn from(widget: ViewTransition<'a, Message, Theme, Renderer>) -> Self {
    Self::new(widget)
  }
}

/// Layer drawn in screen space inside content that `ViewTransition` moves: `child` (window-sized) keeps its
/// place, neither offset nor scaled, and only appears in the content box (`margin` excluded, `reveal` clip
/// included). It is the veil of a group opacity over a background that is not plain: the background below, replayed at `1 - opacity`.
/// The layer takes the bounds of the `ViewTransition` (same transform origin, top center) and sits in a
/// `stack!` above the content.
pub struct ScreenLayer<'a, Message, Theme, Renderer> {
  child: Element<'a, Message, Theme, Renderer>,
  pose: ViewPose,
  window: Size,
  margin: f32,
  /// Share of `height + below` visible from the top (`ViewTransition::reveal`).
  reveal: Option<(f32, f32)>,
}

impl<'a, Message, Theme, Renderer> ScreenLayer<'a, Message, Theme, Renderer> {
  /// `pose`: that of the parent `ViewTransition`; `window`: window size, given to the layer for its layout.
  pub fn new(
    child: impl Into<Element<'a, Message, Theme, Renderer>>,
    pose: ViewPose,
    window: Size,
  ) -> Self {
    Self {
      child: child.into(),
      pose,
      window,
      margin: 0.0,
      reveal: None,
    }
  }

  /// Transparent margin on each side (see `ViewTransition::margin`).
  #[must_use]
  pub fn margin(mut self, margin: f32) -> Self {
    self.margin = margin;
    self
  }

  /// Same clip as `ViewTransition::reveal`.
  #[must_use]
  pub fn reveal(mut self, visible: f32, below: f32) -> Self {
    self.reveal = Some((visible, below));
    self
  }
}

/// Transform that brings a point of the layout frame (whole window, origin at the top left of the screen) back to its place
/// on screen through the `ViewTransition`'s pose: the `inverse` of it, preceded by the move that brings the layer's origin
/// (`bounds`) to the screen's.
fn screen_transformation(bounds: Rectangle, pose: ViewPose) -> Transformation {
  let origin = (bounds.x + bounds.width / 2.0, bounds.y);
  let pose = Transformation::translate(origin.0, origin.1 + pose.offset_y)
    * Transformation::scale(pose.scale)
    * Transformation::translate(-origin.0, -origin.1);
  pose.inverse() * Transformation::translate(-bounds.x, -bounds.y)
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
  for ScreenLayer<'_, Message, Theme, Renderer>
where
  Renderer: iced::advanced::Renderer,
{
  fn children(&self) -> Vec<Tree> {
    vec![Tree::new(&self.child)]
  }

  fn diff(&self, tree: &mut Tree) {
    tree.diff_children(std::slice::from_ref(&self.child));
  }

  fn size(&self) -> Size<Length> {
    Size::new(Length::Fill, Length::Fill)
  }

  fn layout(
    &mut self,
    tree: &mut Tree,
    renderer: &Renderer,
    limits: &layout::Limits,
  ) -> layout::Node {
    let child = self.child.as_widget_mut().layout(
      &mut tree.children[0],
      renderer,
      &layout::Limits::new(Size::ZERO, self.window),
    );
    layout::Node::with_children(
      limits.resolve(Length::Fill, Length::Fill, Size::ZERO),
      vec![child],
    )
  }

  fn draw(
    &self,
    tree: &Tree,
    renderer: &mut Renderer,
    theme: &Theme,
    style: &renderer::Style,
    layout: Layout<'_>,
    _cursor: mouse::Cursor,
    viewport: &Rectangle,
  ) {
    let Some(child_layout) = layout.children().next() else {
      return;
    };
    let bounds = layout.bounds();
    let shown = self.reveal.map_or(bounds.height, |(visible, below)| {
      (bounds.height + below) * visible.clamp(0.0, 1.0)
    });
    let area = Rectangle {
      x: bounds.x + self.margin,
      width: bounds.width - 2.0 * self.margin,
      height: bounds.height.min(shown),
      ..bounds
    };
    let Some(clip) = area.intersection(viewport) else {
      return;
    };
    // Layers opened by the layer (the background `stack!`s) do not intersect with this one: their visible area is the clip, brought back
    // into the layer's layout frame.
    let transformation = screen_transformation(bounds, self.pose);
    let visible = clip * transformation.inverse();
    renderer.with_layer(clip, |renderer| {
      renderer.with_transformation(transformation, |renderer| {
        self.child.as_widget().draw(
          &tree.children[0],
          renderer,
          theme,
          style,
          child_layout,
          mouse::Cursor::Unavailable,
          &visible,
        );
      });
    });
  }
}

impl<'a, Message, Theme, Renderer> From<ScreenLayer<'a, Message, Theme, Renderer>>
  for Element<'a, Message, Theme, Renderer>
where
  Message: 'a,
  Theme: 'a,
  Renderer: iced::advanced::Renderer + 'a,
{
  fn from(layer: ScreenLayer<'a, Message, Theme, Renderer>) -> Self {
    Self::new(layer)
  }
}

#[cfg(test)]
mod tests {
  use super::{Reveal, screen_transformation};
  use crate::motion::ViewPose;
  use iced::{Point, Rectangle, Size, Transformation};

  #[test]
  fn the_revealed_height_counts_the_overflow_below_and_clamps_the_progress() {
    let reveal = |visible| Reveal {
      visible,
      side: 0.0,
      below: 20.0,
    };
    assert_eq!(reveal(0.5).shown_height(100.0), 60.0);
    assert_eq!(reveal(2.0).shown_height(100.0), 120.0);
    assert_eq!(reveal(-1.0).shown_height(100.0), 0.0);
  }

  #[test]
  fn the_screen_layer_lands_unmoved_whatever_the_pose() {
    let bounds = Rectangle::new(Point::new(780.0, 0.0), Size::new(410.0, 300.0));
    let pose = ViewPose {
      opacity: 0.5,
      offset_y: -12.0,
      scale: 0.97,
    };
    // `ViewTransition` transform: origin at the top center of `bounds`.
    let origin = (bounds.x + bounds.width / 2.0, bounds.y);
    let parent = Transformation::translate(origin.0, origin.1 + pose.offset_y)
      * Transformation::scale(pose.scale)
      * Transformation::translate(-origin.0, -origin.1);
    // A point of the layer's layout, at `(u, v)` from its origin, lands at `(u, v)` on screen.
    let point = Point::new(bounds.x + 333.0, bounds.y + 71.0);
    let landed = point * (parent * screen_transformation(bounds, pose));
    assert!((landed.x - 333.0).abs() < 1e-3, "{landed:?}");
    assert!((landed.y - 71.0).abs() < 1e-3, "{landed:?}");
  }
}
