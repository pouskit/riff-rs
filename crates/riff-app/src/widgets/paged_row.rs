//! Row of cards that scrolls sideways, with an arrow on each side that has more: a click turns a page.
//!
//! The arrows, their fades and the movement follow the `scrollable` itself, read after each layout and each frame: no
//! screen keeps them up to date. The movement is drawn here, frame by frame, without a message of its own.

use crate::motion::Gate;
use crate::visuals::state::bezier_ease;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::operation::{Focusable, Scrollable, scrollable::AbsoluteOffset};
use iced::advanced::widget::{self, Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay};
use iced::gradient::Linear;
use iced::{
  Color, Element, Event, Gradient, Length, Point, Radians, Rectangle, Size, Theme, Vector, window,
};
use std::time::Instant;

/// Message of the arrows, read by the row alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
  Back,
  Forward,
}

const PAGES: [Page; 2] = [Page::Back, Page::Forward];

/// Movement of a page: a fast start, a soft end.
const TURN_MS: f32 = 380.0;
const TURN_CURVE: [f32; 4] = [0.2, 0.0, 0.0, 1.0];
/// Less than this hidden on a side counts as its end.
const EDGE: f32 = 4.0;

/// What the row needs to know of its cards.
#[derive(Debug, Clone, Copy)]
pub struct Cards {
  /// From the start of a card to the start of the next one.
  pub pitch: f32,
  pub gap: f32,
  /// Height at which the arrows stand, from the top of the row.
  pub middle: f32,
  /// From the edge of the row to the arrow.
  pub inset: f32,
}

/// What shows of the row.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct View {
  offset: f32,
  width: f32,
  content: f32,
}

impl View {
  fn end(self) -> f32 {
    (self.content - self.width).max(0.0)
  }

  /// There is more on this side.
  fn has_more(self, page: Page) -> bool {
    match page {
      Page::Back => self.offset > EDGE,
      Page::Forward => self.offset < self.end() - EDGE,
    }
  }

  /// Offset of the page after the one at `from`: as many cards as show whole, the first one against the edge.
  fn turned(self, from: f32, page: Page, cards: Cards) -> f32 {
    let whole = ((self.width + cards.gap) / cards.pitch).floor().max(1.0);
    let first = from / cards.pitch;
    let next = match page {
      // The card cut on the right comes first; the one cut on the left, last.
      Page::Forward => (first + 0.01).floor() + whole,
      Page::Back => (first - 0.01).ceil() - whole,
    };
    (next * cards.pitch).clamp(0.0, self.end())
  }
}

#[derive(Debug, Clone, Copy)]
struct Turn {
  from: f32,
  to: f32,
  /// Instant of its first frame.
  start: Option<Instant>,
}

#[derive(Debug, Default)]
struct State {
  view: View,
  turn: Option<Turn>,
}

/// Reads the row, after moving it to `to` if given.
#[derive(Default)]
struct Scroll {
  to: Option<f32>,
  view: Option<View>,
}

impl Operation for Scroll {
  fn scrollable(
    &mut self,
    _id: Option<&widget::Id>,
    bounds: Rectangle,
    content: Rectangle,
    translation: Vector,
    state: &mut dyn Scrollable,
  ) {
    if self.view.is_some() {
      return;
    }
    if let Some(x) = self.to {
      state.scroll_to(AbsoluteOffset {
        x: Some(x),
        y: None,
      });
    }
    self.view = Some(View {
      offset: self.to.unwrap_or(translation.x),
      width: bounds.width,
      content: content.width,
    });
  }

  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
    // Not into the cards.
    if self.view.is_none() {
      operate(self);
    }
  }
}

/// Moves the keyboard focus out of an arrow that leaves, or into the one that stays.
struct Refocus {
  give: bool,
  had: bool,
}

impl Operation for Refocus {
  fn focusable(&mut self, _id: Option<&widget::Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
    self.had |= state.is_focused();
    if self.give {
      state.focus();
    } else {
      state.unfocus();
    }
  }

  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
    operate(self);
  }
}

/// See [`paged_row`].
pub struct PagedRow<'a, Message, Renderer = iced::Renderer> {
  row: Element<'a, Message, Theme, Renderer>,
  arrows: [Element<'a, Page, Theme, Renderer>; 2],
  cards: Cards,
  /// Color of the page behind the row and width of the fade at its cut edges; `None` over a picture.
  fade: Option<(Color, f32)>,
}

/// Wraps `row`, a horizontal `scrollable`. `arrows`: the buttons of [`Page::Back`] and [`Page::Forward`].
pub fn paged_row<'a, Message, Renderer>(
  row: impl Into<Element<'a, Message, Theme, Renderer>>,
  arrows: [Element<'a, Page, Theme, Renderer>; 2],
  cards: Cards,
  fade: Option<(Color, f32)>,
) -> PagedRow<'a, Message, Renderer> {
  PagedRow {
    row: row.into(),
    arrows,
    cards,
    fade,
  }
}

impl<Message, Renderer> PagedRow<'_, Message, Renderer>
where
  Renderer: iced::advanced::Renderer,
{
  /// Reads the row again, moved to `to` if given. An arrow that leaves gives its focus to the other one.
  fn read(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, to: Option<f32>) {
    let mut parts = layout.children();
    let Some(row) = parts.next() else {
      return;
    };
    let mut scroll = Scroll { to, view: None };
    self
      .row
      .as_widget_mut()
      .operate(&mut tree.children[0], row, renderer, &mut scroll);
    let Some(view) = scroll.view else {
      return;
    };
    let state = tree.state.downcast_mut::<State>();
    let before = std::mem::replace(&mut state.view, view);
    let arrows: Vec<Layout<'_>> = parts.collect();
    for (at, page) in PAGES.into_iter().enumerate() {
      if view.has_more(page) || !before.has_more(page) {
        continue;
      }
      let mut focus = |at: usize, give: bool| {
        let mut refocus = Refocus { give, had: false };
        if let Some(layout) = arrows.get(at) {
          self.arrows[at].as_widget_mut().operate(
            &mut tree.children[at + 1],
            *layout,
            renderer,
            &mut refocus,
          );
        }
        refocus.had
      };
      if focus(at, false) && view.has_more(PAGES[1 - at]) {
        focus(1 - at, true);
      }
    }
  }
}

impl<Message, Renderer> Widget<Message, Theme, Renderer> for PagedRow<'_, Message, Renderer>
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
    std::iter::once(Tree::new(&self.row))
      .chain(self.arrows.iter().map(Tree::new))
      .collect()
  }

  fn diff(&self, tree: &mut Tree) {
    // The tree may belong to another widget: see `Focus::diff`.
    if tree.tag == tree::Tag::of::<State>() && tree.children.len() == 1 + self.arrows.len() {
      tree.children[0].diff(&self.row);
      for (tree, arrow) in tree.children[1..].iter_mut().zip(&self.arrows) {
        tree.diff(arrow);
      }
    } else {
      tree.tag = tree::Tag::of::<State>();
      tree.state = self.state();
      tree.children = self.children();
    }
  }

  fn size(&self) -> Size<Length> {
    self.row.as_widget().size()
  }

  fn size_hint(&self) -> Size<Length> {
    self.row.as_widget().size_hint()
  }

  fn layout(
    &mut self,
    tree: &mut Tree,
    renderer: &Renderer,
    limits: &layout::Limits,
  ) -> layout::Node {
    let row = self
      .row
      .as_widget_mut()
      .layout(&mut tree.children[0], renderer, limits);
    let size = row.size();
    let mut nodes = vec![row];
    for (at, page) in PAGES.into_iter().enumerate() {
      let arrow = self.arrows[at].as_widget_mut().layout(
        &mut tree.children[at + 1],
        renderer,
        &layout::Limits::new(Size::ZERO, size),
      );
      let side = arrow.size();
      let x = match page {
        Page::Back => self.cards.inset,
        Page::Forward => size.width - self.cards.inset - side.width,
      };
      nodes.push(arrow.move_to(Point::new(x, self.cards.middle - side.height / 2.0)));
    }
    let node = layout::Node::with_children(size, nodes);
    self.read(tree, Layout::new(&node), renderer, None);
    node
  }

  fn operate(
    &mut self,
    tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
    operation: &mut dyn Operation,
  ) {
    let view = tree.state.downcast_ref::<State>().view;
    let mut parts = layout.children();
    let row = parts.next();
    // The arrows first: Tab reaches them before the cards they bring.
    for ((at, page), layout) in PAGES.into_iter().enumerate().zip(parts) {
      if view.has_more(page) {
        self.arrows[at].as_widget_mut().operate(
          &mut tree.children[at + 1],
          layout,
          renderer,
          operation,
        );
      }
    }
    if let Some(row) = row {
      self
        .row
        .as_widget_mut()
        .operate(&mut tree.children[0], row, renderer, operation);
    }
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
    let frame = match event {
      Event::Window(window::Event::RedrawRequested(now)) => Some(*now),
      _ => None,
    };
    let state = tree.state.downcast_mut::<State>();
    if let (Some(now), Some(turn)) = (frame, &mut state.turn) {
      let start = *turn.start.get_or_insert(now);
      let ms = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
      let progress = if Gate::BOTH.instant() {
        1.0
      } else {
        (ms / TURN_MS).min(1.0)
      };
      let x = turn.from + (turn.to - turn.from) * bezier_ease(TURN_CURVE, progress);
      if progress < 1.0 {
        shell.request_redraw();
      } else {
        state.turn = None;
      }
      self.read(tree, layout, renderer, Some(x));
    }
    let view = tree.state.downcast_ref::<State>().view;
    let mut covered = false;
    let mut pressed = Vec::new();
    for ((at, page), arrow) in PAGES.into_iter().enumerate().zip(layout.children().skip(1)) {
      if !view.has_more(page) {
        continue;
      }
      covered |= cursor.is_over(arrow.bounds());
      let mut own = Shell::new(&mut pressed);
      self.arrows[at].as_widget_mut().update(
        &mut tree.children[at + 1],
        event,
        arrow,
        cursor,
        renderer,
        clipboard,
        &mut own,
        viewport,
      );
      if own.is_event_captured() {
        shell.capture_event();
      }
      if own.is_layout_invalid() {
        shell.invalidate_layout();
      }
      shell.request_redraw_at(own.redraw_request());
    }
    let state = tree.state.downcast_mut::<State>();
    for page in pressed {
      // A click during a movement turns one more page, from where it goes.
      let from = state.turn.map_or(view.offset, |turn| turn.to);
      state.turn = Some(Turn {
        from: view.offset,
        to: view.turned(from, page, self.cards),
        start: None,
      });
      shell.request_redraw();
    }
    let Some(row) = layout.children().next() else {
      return;
    };
    if shell.is_event_captured() {
      return;
    }
    // The card under an arrow is not under the pointer.
    let cursor = if covered {
      mouse::Cursor::Unavailable
    } else {
      cursor
    };
    self.row.as_widget_mut().update(
      &mut tree.children[0],
      event,
      row,
      cursor,
      renderer,
      clipboard,
      shell,
      viewport,
    );
    if frame.is_some() {
      self.read(tree, layout, renderer, None);
    } else if matches!(event, Event::Mouse(mouse::Event::WheelScrolled { .. })) {
      self.read(tree, layout, renderer, None);
      let state = tree.state.downcast_mut::<State>();
      // The wheel takes over.
      if state.view.offset != view.offset {
        state.turn = None;
      }
    }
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
    let mut parts = layout.children();
    let Some(row) = parts.next() else {
      return;
    };
    self.row.as_widget().draw(
      &tree.children[0],
      renderer,
      theme,
      style,
      row,
      cursor,
      viewport,
    );
    let view = tree.state.downcast_ref::<State>().view;
    let Some(clip) = layout.bounds().intersection(viewport) else {
      return;
    };
    // An empty layer would skew the merge of the layers above (`Stack::merge`).
    if !PAGES.into_iter().any(|page| view.has_more(page)) {
      return;
    }
    renderer.with_layer(clip, |renderer| {
      for ((at, page), arrow) in PAGES.into_iter().enumerate().zip(parts) {
        if !view.has_more(page) {
          continue;
        }
        if let Some((color, width)) = self.fade {
          let bounds = layout.bounds();
          let clear = Color { a: 0.0, ..color };
          let (x, from, to) = match page {
            Page::Back => (bounds.x, color, clear),
            Page::Forward => (bounds.x + bounds.width - width, clear, color),
          };
          let fade = Linear::new(Radians(std::f32::consts::FRAC_PI_2))
            .add_stop(0.0, from)
            .add_stop(1.0, to);
          renderer.fill_quad(
            Quad {
              bounds: Rectangle { x, width, ..bounds },
              ..Quad::default()
            },
            Gradient::Linear(fade),
          );
        }
        self.arrows[at].as_widget().draw(
          &tree.children[at + 1],
          renderer,
          theme,
          style,
          arrow,
          cursor,
          &clip,
        );
      }
    });
  }

  fn mouse_interaction(
    &self,
    tree: &Tree,
    layout: Layout<'_>,
    cursor: mouse::Cursor,
    viewport: &Rectangle,
    renderer: &Renderer,
  ) -> mouse::Interaction {
    let view = tree.state.downcast_ref::<State>().view;
    let mut parts = layout.children();
    let row = parts.next();
    for ((at, page), arrow) in PAGES.into_iter().enumerate().zip(parts) {
      if view.has_more(page) && cursor.is_over(arrow.bounds()) {
        return self.arrows[at].as_widget().mouse_interaction(
          &tree.children[at + 1],
          arrow,
          cursor,
          viewport,
          renderer,
        );
      }
    }
    row.map_or(mouse::Interaction::None, |row| {
      self
        .row
        .as_widget()
        .mouse_interaction(&tree.children[0], row, cursor, viewport, renderer)
    })
  }

  fn overlay<'b>(
    &'b mut self,
    tree: &'b mut Tree,
    layout: Layout<'b>,
    renderer: &Renderer,
    viewport: &Rectangle,
    translation: Vector,
  ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
    self.row.as_widget_mut().overlay(
      &mut tree.children[0],
      layout.children().next()?,
      renderer,
      viewport,
      translation,
    )
  }
}

impl<'a, Message, Renderer> From<PagedRow<'a, Message, Renderer>>
  for Element<'a, Message, Theme, Renderer>
where
  Message: 'a,
  Renderer: iced::advanced::Renderer + 'a,
{
  fn from(widget: PagedRow<'a, Message, Renderer>) -> Self {
    Self::new(widget)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const CARDS: Cards = Cards {
    pitch: 110.0,
    gap: 10.0,
    middle: 0.0,
    inset: 0.0,
  };

  fn view(offset: f32) -> View {
    // Six cards of 100 with 10 between them, three and a half on screen.
    View {
      offset,
      width: 370.0,
      content: 650.0,
    }
  }

  #[test]
  fn each_arrow_shows_only_while_its_side_has_more() {
    let shown = |offset| PAGES.map(|page| view(offset).has_more(page));
    assert_eq!(shown(0.0), [false, true]);
    assert_eq!(shown(110.0), [true, true]);
    assert_eq!(shown(280.0), [true, false], "the end");
    let whole = View {
      content: 300.0,
      ..view(0.0)
    };
    assert!(PAGES.into_iter().all(|page| !whole.has_more(page)));
  }

  #[test]
  fn a_page_brings_the_cut_card_first_and_stops_at_the_ends() {
    let turned = |offset: f32, page| view(offset).turned(offset, page, CARDS);
    let long = |offset: f32, page| {
      View {
        content: 3000.0,
        ..view(offset)
      }
      .turned(offset, page, CARDS)
    };
    assert_eq!(long(0.0, Page::Forward), 330.0);
    assert_eq!(long(330.0, Page::Forward), 660.0);
    assert_eq!(long(660.0, Page::Back), 330.0);
    // From between two cards, left by the wheel.
    assert_eq!(long(350.0, Page::Forward), 660.0);
    assert_eq!(long(350.0, Page::Back), 110.0);
    assert_eq!(turned(0.0, Page::Forward), 280.0, "no further than the end");
    assert_eq!(turned(280.0, Page::Back), 0.0);
    let narrow = View {
      width: 60.0,
      ..view(0.0)
    };
    assert_eq!(narrow.turned(0.0, Page::Forward, CARDS), 110.0);
  }
}
