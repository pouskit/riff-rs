//! Control hover recomputed on each event, as Chromium does after a layout.
//!
//! Riff: an element removed from the DOM loses its state, an element with `display: none` loses `:hover` and has no transition to
//! its display, an element that appears under a still pointer becomes hovered on the next frame (Chromium recomputes hover
//! after a layout and then sends enter and exit events: `codereview.chromium.org/2956023004`, commit
//! `c0b6b772`). `iced::widget::MouseArea` publishes `on_exit` only if its widget still exists: a control that disappears under the
//! pointer would keep its target at 1 in `ControlHover`.
//!
//! [`HoverTrack`] is the hover state of each widget that carries a `ControlHover` key (`Focus`, [`HoverArea`]): it compares
//! the hover on each event (redraw included, iced 0.14's `MouseArea` does the same: `iced_widget-0.14.2/src/mouse_area.rs:342`),
//! publishes enter and exit, the exit of the old key when the widget changes instance in its place, and reports its disappearance
//! (`Drop`) to the application, which forgets the key at the next message (`motion::take_gone`).

use crate::motion::{self, ControlKey};
use crate::ui::UiMessage;
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::{Element, Event, Length, Rectangle, Size, Theme, Vector};

/// Hover key of a widget and how to turn it into an application message.
pub struct Hover<'a, Message> {
  pub(crate) key: ControlKey,
  pub(crate) send: Box<dyn Fn(UiMessage) -> Message + 'a>,
}

/// Hover state of a widget: the instance it represents and whether the pointer is over it.
#[derive(Debug, Default)]
pub struct HoverTrack {
  key: Option<ControlKey>,
  over: bool,
}

impl HoverTrack {
  /// Recomputes the hover of instance `key`: `over` is the pointer state on the current bounds. Returns the messages to publish:
  /// forgetting the instance that previously occupied the slot (the list changed under the pointer), then the enter or exit.
  /// A new widget starts outside hover: if it appears under a still pointer, the first frame publishes the enter.
  #[must_use]
  pub fn sync(&mut self, key: ControlKey, over: bool) -> Vec<UiMessage> {
    let mut messages = Vec::new();
    if self.key != Some(key) {
      if let (true, Some(old)) = (self.over, self.key) {
        messages.push(UiMessage::ControlGone(old));
      }
      self.key = Some(key);
      self.over = false;
    }
    if over != self.over {
      self.over = over;
      messages.push(UiMessage::ControlHover(key, over));
    }
    messages
  }
}

impl Drop for HoverTrack {
  /// The widget leaves the tree: no pointer exit will arrive for the removed element.
  fn drop(&mut self) {
    if let (true, Some(key)) = (self.over, self.key) {
      motion::mark_gone(key);
    }
  }
}

/// Hover area for content: `mouse_area(content).on_enter().on_exit()` tracked by [`HoverTrack`].
pub struct HoverArea<'a, Message, Renderer = iced::Renderer> {
  content: Element<'a, Message, Theme, Renderer>,
  hover: Hover<'a, Message>,
}

/// Wraps `content` to publish the hover of `key`.
pub fn area<'a, Message, Renderer>(
  key: ControlKey,
  send: impl Fn(UiMessage) -> Message + 'a,
  content: impl Into<Element<'a, Message, Theme, Renderer>>,
) -> HoverArea<'a, Message, Renderer> {
  HoverArea {
    content: content.into(),
    hover: Hover {
      key,
      send: Box::new(send),
    },
  }
}

impl<Message, Renderer> Widget<Message, Theme, Renderer> for HoverArea<'_, Message, Renderer>
where
  Renderer: iced::advanced::Renderer,
{
  fn tag(&self) -> tree::Tag {
    tree::Tag::of::<HoverTrack>()
  }

  fn state(&self) -> tree::State {
    tree::State::new(HoverTrack::default())
  }

  fn children(&self) -> Vec<Tree> {
    vec![Tree::new(&self.content)]
  }

  fn diff(&self, tree: &mut Tree) {
    // `keyed_column` calls `diff` without comparing types when keys change: the tree may belong to another widget.
    if tree.tag == tree::Tag::of::<HoverTrack>() {
      tree.diff_children(std::slice::from_ref(&self.content));
    } else {
      tree.tag = tree::Tag::of::<HoverTrack>();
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
    self.content.as_widget_mut().update(
      &mut tree.children[0],
      event,
      layout,
      cursor,
      renderer,
      clipboard,
      shell,
      viewport,
    );
    let over = cursor.is_over(layout.bounds());
    for message in tree
      .state
      .downcast_mut::<HoverTrack>()
      .sync(self.hover.key, over)
    {
      shell.publish((self.hover.send)(message));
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

impl<'a, Message, Renderer> From<HoverArea<'a, Message, Renderer>>
  for Element<'a, Message, Theme, Renderer>
where
  Message: 'a,
  Renderer: iced::advanced::Renderer + 'a,
{
  fn from(area: HoverArea<'a, Message, Renderer>) -> Self {
    Element::new(area)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use iced::widget::text;
  use iced::{Point, window};
  use iced_test::Simulator;
  use std::time::Instant;

  fn key(name: &'static str) -> ControlKey {
    ControlKey::from(name)
  }

  /// Messages in a comparable form: `Enter`, `Exit` or `Gone`, and the key.
  fn shape(messages: Vec<UiMessage>) -> Vec<(&'static str, ControlKey)> {
    messages
      .into_iter()
      .map(|message| match message {
        UiMessage::ControlHover(key, true) => ("enter", key),
        UiMessage::ControlHover(key, false) => ("exit", key),
        UiMessage::ControlGone(key) => ("gone", key),
        other => panic!("unexpected message: {other:?}"),
      })
      .collect()
  }

  #[test]
  fn a_fresh_widget_under_a_still_pointer_enters_on_its_first_event() {
    let mut track = HoverTrack::default();
    assert_eq!(shape(track.sync(key("a"), true)), [("enter", key("a"))]);
    assert!(track.sync(key("a"), true).is_empty());
  }

  #[test]
  fn leaving_publishes_the_exit_once() {
    let mut track = HoverTrack::default();
    let _ = track.sync(key("a"), true);
    assert_eq!(shape(track.sync(key("a"), false)), [("exit", key("a"))]);
    assert!(track.sync(key("a"), false).is_empty());
  }

  #[test]
  fn a_new_instance_in_the_same_place_forgets_the_old_one_then_enters() {
    let mut track = HoverTrack::default();
    let _ = track.sync(key("a"), true);
    assert_eq!(
      shape(track.sync(key("b"), true)),
      [("gone", key("a")), ("enter", key("b"))]
    );
  }

  #[test]
  fn a_new_instance_in_the_same_place_does_not_forget_an_instance_that_was_not_hovered() {
    let mut track = HoverTrack::default();
    let _ = track.sync(key("a"), false);
    assert!(track.sync(key("b"), false).is_empty());
  }

  #[test]
  fn dropping_a_hovered_widget_queues_its_key_and_a_quiet_one_queues_nothing() {
    let _ = motion::take_gone();
    drop(HoverTrack::default());
    let mut quiet = HoverTrack::default();
    let _ = quiet.sync(key("quiet"), false);
    drop(quiet);
    assert!(motion::take_gone().is_empty());
    let mut hovered = HoverTrack::default();
    let _ = hovered.sync(key("hovered"), true);
    drop(hovered);
    assert_eq!(motion::take_gone(), vec![key("hovered")]);
    assert!(motion::take_gone().is_empty());
  }

  /// Hover area of a text in an iced simulator: the text fills the top-left corner.
  fn simulator<'a>(name: &'static str) -> Simulator<'a, UiMessage> {
    let content: Element<'a, UiMessage> = text("Row").into();
    Simulator::new(area::<UiMessage, iced::Renderer>(
      key(name),
      |message| message,
      content,
    ))
  }

  fn redraw() -> Event {
    Event::Window(window::Event::RedrawRequested(Instant::now()))
  }

  #[test]
  fn an_area_under_a_still_pointer_enters_on_the_first_redraw_without_any_movement() {
    let mut sim = simulator("row");
    sim.point_at(Point::new(4.0, 4.0));
    let _ = sim.simulate([redraw()]);
    assert_eq!(
      shape(sim.into_messages().collect()),
      [("enter", key("row"))]
    );
  }

  #[test]
  fn an_area_away_from_the_pointer_publishes_nothing() {
    let mut sim = simulator("row");
    sim.point_at(Point::new(600.0, 500.0));
    let _ = sim.simulate([redraw()]);
    assert!(sim.into_messages().next().is_none());
  }

  #[test]
  fn a_hovered_area_removed_from_the_tree_queues_its_key() {
    let _ = motion::take_gone();
    let mut sim = simulator("removed");
    sim.point_at(Point::new(4.0, 4.0));
    let _ = sim.simulate([redraw()]);
    assert!(motion::take_gone().is_empty(), "still in the tree");
    drop(sim);
    assert_eq!(motion::take_gone(), vec![key("removed")]);
  }
}
