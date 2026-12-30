//! Wheel over a horizontally scrolling row: [`horizontal_wheel`] leaves the vertical wheel to the page,
//! [`turned_wheel`] turns it into a horizontal one where nothing else scrolls. [`zoom_wheel`] takes the wheel turned
//! with Ctrl, over the whole window.
//!
//! `bindFilteredWheel` only takes over horizontal wheel or Shift + wheel:
//! the vertical wheel scrolls the page even above a row. iced's `scrollable`
//! turns every wheel event into horizontal scrolling; this container only forwards the same cases to it.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::keyboard;
use iced::{Element, Event, Length, Rectangle, Size, Theme, Vector};

#[derive(Debug, Clone, Copy, Default)]
struct State {
  modifiers: keyboard::Modifiers,
  /// Part of a zoom step already turned: fine wheels and touchpads send less than one at a time.
  zoom: f32,
}

/// What becomes of the wheel over the content.
enum Mode<Message> {
  /// Only the horizontal wheel goes through.
  Horizontal,
  /// The vertical wheel is turned into a horizontal one.
  Turned,
  /// With Ctrl, each step gives this message, 1 or -1, and nothing scrolls.
  Zoom(fn(i32) -> Message),
}

/// Pixels of a touchpad that count as a step of a wheel.
const PIXELS_PER_STEP: f32 = 60.0;

/// Content that gets only some of the wheel. See [`horizontal_wheel`], [`turned_wheel`] and [`zoom_wheel`].
pub struct FilteredWheel<'a, Message, Renderer = iced::Renderer> {
  content: Element<'a, Message, Theme, Renderer>,
  mode: Mode<Message>,
}

/// Wraps `content` (a horizontal `scrollable`).
pub fn horizontal_wheel<'a, Message, Renderer>(
  content: impl Into<Element<'a, Message, Theme, Renderer>>,
) -> FilteredWheel<'a, Message, Renderer> {
  FilteredWheel {
    content: content.into(),
    mode: Mode::Horizontal,
  }
}

/// Wraps `content` (a horizontal `scrollable`) that the vertical wheel scrolls too. The `scrollable` keeps the event
/// only when its row moves.
pub fn turned_wheel<'a, Message, Renderer>(
  content: impl Into<Element<'a, Message, Theme, Renderer>>,
) -> FilteredWheel<'a, Message, Renderer> {
  FilteredWheel {
    content: content.into(),
    mode: Mode::Turned,
  }
}

/// Wraps the whole window: Ctrl and the wheel change the size of the interface instead of scrolling.
pub fn zoom_wheel<'a, Message, Renderer>(
  content: impl Into<Element<'a, Message, Theme, Renderer>>,
  zoom: fn(i32) -> Message,
) -> FilteredWheel<'a, Message, Renderer> {
  FilteredWheel {
    content: content.into(),
    mode: Mode::Zoom(zoom),
  }
}

/// Whole steps in what the wheel turned, the rest left in `turned`.
fn whole_steps(turned: &mut f32, delta: mouse::ScrollDelta) -> i32 {
  *turned += match delta {
    mouse::ScrollDelta::Lines { y, .. } => y,
    mouse::ScrollDelta::Pixels { y, .. } => y / PIXELS_PER_STEP,
  };
  let steps = turned.trunc();
  *turned -= steps;
  steps as i32
}

/// A mostly vertical wheel as a horizontal one, down going right. `None`: left as it is. Shift turns it already, in
/// `scrollable` or before it (macOS).
fn turned(delta: mouse::ScrollDelta, shift: bool) -> Option<mouse::ScrollDelta> {
  use mouse::ScrollDelta::{Lines, Pixels};
  let (Lines { x, y } | Pixels { x, y }) = delta;
  if reaches_row(x, y, shift) {
    return None;
  }
  Some(match delta {
    Lines { .. } => Lines { x: y, y: 0.0 },
    Pixels { .. } => Pixels { x: y, y: 0.0 },
  })
}

/// True if the wheel must reach the row: more horizontal than vertical, or Shift held.
fn reaches_row(x: f32, y: f32, shift: bool) -> bool {
  shift || x.abs() > y.abs()
}

impl<Message, Renderer> Widget<Message, Theme, Renderer> for FilteredWheel<'_, Message, Renderer>
where
  Renderer: iced::advanced::Renderer,
{
  fn tag(&self) -> tree::Tag {
    tree::Tag::of::<State>()
  }

  fn state(&self) -> tree::State {
    tree::State::new(State::default())
  }

  fn children(&self) -> Vec<Tree> {
    vec![Tree::new(&self.content)]
  }

  fn diff(&self, tree: &mut Tree) {
    if tree.tag == tree::Tag::of::<State>() {
      tree.diff_children(std::slice::from_ref(&self.content));
    } else {
      tree.tag = tree::Tag::of::<State>();
      tree.state = self.state();
      tree.children = self.children();
    }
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
    self
      .content
      .as_widget_mut()
      .layout(&mut tree.children[0], renderer, limits)
  }

  fn operate(
    &mut self,
    tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
    operation: &mut dyn Operation,
  ) {
    self
      .content
      .as_widget_mut()
      .operate(&mut tree.children[0], layout, renderer, operation);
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
    let state = tree.state.downcast_mut::<State>();
    let mut turned_event = None;
    match event {
      Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
        state.modifiers = *modifiers;
        state.zoom = 0.0;
      }
      Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
        let (mouse::ScrollDelta::Lines { x, y } | mouse::ScrollDelta::Pixels { x, y }) = *delta;
        let shift = state.modifiers.shift();
        match self.mode {
          Mode::Zoom(zoom) if state.modifiers.control() || state.modifiers.command() => {
            let steps = whole_steps(&mut state.zoom, *delta);
            for _ in 0..steps.abs() {
              shell.publish(zoom(steps.signum()));
            }
            shell.capture_event();
            return;
          }
          Mode::Zoom(_) => {}
          Mode::Turned => {
            turned_event = turned(*delta, shift)
              .map(|delta| Event::Mouse(mouse::Event::WheelScrolled { delta }));
          }
          Mode::Horizontal if !reaches_row(x, y, shift) => return,
          Mode::Horizontal => {}
        }
      }
      _ => {}
    }
    self.content.as_widget_mut().update(
      &mut tree.children[0],
      turned_event.as_ref().unwrap_or(event),
      layout,
      cursor,
      renderer,
      clipboard,
      shell,
      viewport,
    );
  }

  fn mouse_interaction(
    &self,
    tree: &Tree,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    viewport: &Rectangle,
    renderer: &Renderer,
  ) -> mouse::Interaction {
    self.content.as_widget().mouse_interaction(
      &tree.children[0],
      layout,
      cursor,
      viewport,
      renderer,
    )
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
    self.content.as_widget().draw(
      &tree.children[0],
      renderer,
      theme,
      style,
      layout,
      cursor,
      viewport,
    );
  }

  fn overlay<'b>(
    &'b mut self,
    tree: &'b mut Tree,
    layout: Layout<'b>,
    renderer: &Renderer,
    viewport: &Rectangle,
    translation: Vector,
  ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
    self.content.as_widget_mut().overlay(
      &mut tree.children[0],
      layout,
      renderer,
      viewport,
      translation,
    )
  }
}

impl<'a, Message, Renderer> From<FilteredWheel<'a, Message, Renderer>>
  for Element<'a, Message, Theme, Renderer>
where
  Message: 'a,
  Renderer: iced::advanced::Renderer + 'a,
{
  fn from(wheel: FilteredWheel<'a, Message, Renderer>) -> Self {
    Element::new(wheel)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn only_the_horizontal_wheel_or_shift_reaches_the_row() {
    assert!(!reaches_row(0.0, 3.0, false));
    assert!(!reaches_row(1.0, -3.0, false));
    assert!(reaches_row(3.0, 1.0, false));
    assert!(reaches_row(0.0, 3.0, true));
  }

  #[test]
  fn fine_wheels_add_up_to_whole_zoom_steps() {
    use mouse::ScrollDelta::{Lines, Pixels};
    let mut turned = 0.0;
    assert_eq!(whole_steps(&mut turned, Lines { x: 0.0, y: 1.0 }), 1);
    assert_eq!(whole_steps(&mut turned, Lines { x: 0.0, y: -2.0 }), -2);
    let quarter = Pixels { x: 0.0, y: 15.0 };
    let steps: Vec<i32> = (0..4).map(|_| whole_steps(&mut turned, quarter)).collect();
    assert_eq!(steps, [0, 0, 0, 1]);
  }

  #[test]
  fn a_vertical_wheel_is_turned_into_a_horizontal_one() {
    use mouse::ScrollDelta::{Lines, Pixels};
    let lines = |x, y| Lines { x, y };
    assert_eq!(turned(lines(0.0, -3.0), false), Some(lines(-3.0, 0.0)));
    assert_eq!(
      turned(Pixels { x: 1.0, y: 8.0 }, false),
      Some(Pixels { x: 8.0, y: 0.0 })
    );
    assert_eq!(turned(lines(3.0, 1.0), false), None, "already horizontal");
    assert_eq!(
      turned(lines(0.0, 3.0), true),
      None,
      "Shift turns it already"
    );
  }
}
