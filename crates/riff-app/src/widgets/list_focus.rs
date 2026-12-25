//! A whole list as one stop of Tab. Its rows are built only near the screen, so the focus is held here, around the
//! list, and never by a row.

use crate::ui::ListId;
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::operation::{self, Focusable, Outcome, Scrollable};
use iced::advanced::widget::{self, Id, Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::keyboard::{self, key};
use iced::widget::scrollable::AbsoluteOffset;
use iced::{Element, Event, Length, Rectangle, Size, Theme, Vector, touch, window};
use std::any::Any;

/// Room kept around a revealed row, for its ring.
const RING_ROOM: f32 = 4.0;

/// A key that acts on the rows of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKey {
  Up,
  Down,
  PageUp,
  PageDown,
  Home,
  End,
  Remove,
}

impl RowKey {
  #[must_use]
  pub const fn of(key: &keyboard::Key) -> Option<Self> {
    let keyboard::Key::Named(named) = key else {
      return None;
    };
    Some(match named {
      key::Named::ArrowUp => Self::Up,
      key::Named::ArrowDown => Self::Down,
      key::Named::PageUp => Self::PageUp,
      key::Named::PageDown => Self::PageDown,
      key::Named::Home => Self::Home,
      key::Named::End => Self::End,
      key::Named::Delete => Self::Remove,
      _ => return None,
    })
  }
}

/// Reported by each row of a list to the widget operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowMark {
  pub list: ListId,
  pub index: usize,
}

/// The rows entirely on screen (`first..end`, empty if none) and the rows one page moves by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Shown {
  pub first: usize,
  pub end: usize,
  pub page: usize,
}

/// Key left by [`focus_list`] for the list to send once it has the focus.
#[derive(Debug, Default)]
struct Pending(Option<RowKey>);

#[derive(Debug)]
struct State {
  focused: bool,
  pending: Pending,
  list: ListId,
  epoch: u64,
}

impl Focusable for State {
  fn is_focused(&self) -> bool {
    self.focused
  }

  fn focus(&mut self) {
    self.focused = true;
  }

  fn unfocus(&mut self) {
    self.focused = false;
  }
}

/// Passes everything on but the focusable widgets: those of the list are not stops of Tab.
struct NoStops<'a, T>(&'a mut dyn Operation<T>);

impl<T> Operation<T> for NoStops<'_, T> {
  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
    self
      .0
      .traverse(&mut |operation| operate(&mut NoStops(operation)));
  }

  fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
    self.0.container(id, bounds);
  }

  fn scrollable(
    &mut self,
    id: Option<&Id>,
    bounds: Rectangle,
    content_bounds: Rectangle,
    translation: Vector,
    state: &mut dyn Scrollable,
  ) {
    self
      .0
      .scrollable(id, bounds, content_bounds, translation, state);
  }

  fn text_input(
    &mut self,
    id: Option<&Id>,
    bounds: Rectangle,
    state: &mut dyn operation::TextInput,
  ) {
    self.0.text_input(id, bounds, state);
  }

  fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) {
    self.0.text(id, bounds, text);
  }

  fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
    self.0.custom(id, bounds, state);
  }
}

struct OnScreen {
  list: ListId,
  viewport: Rectangle,
  rows: Option<(usize, usize)>,
}

impl Operation for OnScreen {
  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
    operate(self);
  }

  fn custom(&mut self, _id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
    let Some(mark) = state.downcast_ref::<RowMark>() else {
      return;
    };
    let bottom = self.viewport.y + self.viewport.height;
    if mark.list == self.list
      && bounds.y >= self.viewport.y - 0.5
      && bounds.y + bounds.height <= bottom + 0.5
    {
      let (first, end) = self.rows.unwrap_or((mark.index, mark.index + 1));
      self.rows = Some((first.min(mark.index), end.max(mark.index + 1)));
    }
  }
}

type OnKey<'a, Message> = Box<dyn Fn(RowKey, Shown) -> Message + 'a>;
type OnFocus<'a, Message> = Box<dyn Fn(bool, Shown) -> Message + 'a>;

/// The list around `content`. See [`list_focus`].
pub struct ListFocus<'a, Message, Renderer = iced::Renderer> {
  content: Element<'a, Message, Theme, Renderer>,
  list: ListId,
  epoch: u64,
  held: bool,
  rows: usize,
  pitch: f32,
  hides_stops: bool,
  on_key: OnKey<'a, Message>,
  on_focus: OnFocus<'a, Message>,
}

/// Wraps the rows of `list`. `held`: what the app believes of the focus, `on_focus` corrects it; `on_key` receives the
/// arrows and the like while the list has the focus.
pub fn list_focus<'a, Message, Renderer>(
  list: ListId,
  held: bool,
  content: impl Into<Element<'a, Message, Theme, Renderer>>,
  on_key: impl Fn(RowKey, Shown) -> Message + 'a,
  on_focus: impl Fn(bool, Shown) -> Message + 'a,
) -> ListFocus<'a, Message, Renderer> {
  ListFocus {
    content: content.into(),
    list,
    epoch: 0,
    held,
    rows: 0,
    pitch: 1.0,
    hides_stops: true,
    on_key: Box::new(on_key),
    on_focus: Box::new(on_focus),
  }
}

impl<Message, Renderer> ListFocus<'_, Message, Renderer> {
  /// Number of rows and distance from one to the next. A list without a row is no stop of Tab.
  #[must_use]
  pub fn rows(mut self, rows: usize, pitch: f32) -> Self {
    self.rows = rows;
    self.pitch = pitch;
    self
  }

  /// A new value drops the focus: the page shows other rows.
  #[must_use]
  pub fn epoch(mut self, epoch: u64) -> Self {
    self.epoch = epoch;
    self
  }

  /// The content keeps its own stops of Tab: it holds more than rows.
  #[must_use]
  pub fn keep_stops(mut self) -> Self {
    self.hides_stops = false;
    self
  }
}

impl<Message, Renderer> ListFocus<'_, Message, Renderer>
where
  Renderer: iced::advanced::Renderer,
{
  fn shown(
    &mut self,
    tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &Renderer,
    viewport: Rectangle,
  ) -> Shown {
    let mut seen = OnScreen {
      list: self.list,
      viewport,
      rows: None,
    };
    self
      .content
      .as_widget_mut()
      .operate(&mut tree.children[0], layout, renderer, &mut seen);
    let (first, end) = seen.rows.unwrap_or_default();
    Shown {
      first,
      end,
      page: ((viewport.height / self.pitch.max(1.0)) as usize)
        .saturating_sub(1)
        .max(1),
    }
  }
}

impl<Message, Renderer> Widget<Message, Theme, Renderer> for ListFocus<'_, Message, Renderer>
where
  Renderer: iced::advanced::Renderer,
{
  fn tag(&self) -> tree::Tag {
    tree::Tag::of::<State>()
  }

  fn state(&self) -> tree::State {
    tree::State::new(State {
      focused: false,
      pending: Pending::default(),
      list: self.list,
      epoch: self.epoch,
    })
  }

  fn children(&self) -> Vec<Tree> {
    vec![Tree::new(&self.content)]
  }

  fn diff(&self, tree: &mut Tree) {
    // As in `Focus`: `keyed_column` may hand over the tree of another widget.
    if tree.tag != tree::Tag::of::<State>() {
      tree.tag = tree::Tag::of::<State>();
      tree.state = self.state();
      tree.children = self.children();
      return;
    }
    let state = tree.state.downcast_mut::<State>();
    if state.list != self.list || state.epoch != self.epoch {
      *state = State {
        focused: false,
        pending: Pending::default(),
        list: self.list,
        epoch: self.epoch,
      };
    }
    tree.diff_children(std::slice::from_ref(&self.content));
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
    let id = Id::new(self.list.focus_id());
    let state = tree.state.downcast_mut::<State>();
    operation.container(Some(&id), layout.bounds());
    if self.rows > 0 {
      operation.focusable(Some(&id), layout.bounds(), state);
      operation.custom(Some(&id), layout.bounds(), &mut state.pending);
    }
    let hides = self.hides_stops;
    let content = &mut self.content;
    let child = &mut tree.children[0];
    operation.traverse(&mut |operation| {
      if hides {
        content
          .as_widget_mut()
          .operate(child, layout, renderer, &mut NoStops(operation));
      } else {
        content
          .as_widget_mut()
          .operate(child, layout, renderer, operation);
      }
    });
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
    // Before the content, which may capture the press.
    if matches!(
      event,
      Event::Mouse(mouse::Event::ButtonPressed(_))
        | Event::Touch(touch::Event::FingerPressed { .. })
    ) {
      let state = tree.state.downcast_mut::<State>();
      if state.focused {
        state.focused = false;
        shell.request_redraw();
      }
    }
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
    match event {
      Event::Window(window::Event::RedrawRequested(_)) => {
        let state = tree.state.downcast_mut::<State>();
        let (focused, key) = (state.focused, state.pending.0.take());
        if key.is_some() || focused != self.held {
          let shown = self.shown(tree, layout, renderer, *viewport);
          shell.publish(match key {
            Some(key) => (self.on_key)(key, shown),
            None => (self.on_focus)(focused, shown),
          });
        }
      }
      Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modifiers,
        repeat,
        ..
      }) if tree.state.downcast_ref::<State>().focused
        && !shell.is_event_captured()
        && modifiers.is_empty()
        && self.rows > 0 =>
      {
        // Mac laptops have no Delete key.
        let mac_delete =
          cfg!(target_os = "macos") && *key == keyboard::Key::Named(key::Named::Backspace);
        let Some(key) = RowKey::of(key).or(mac_delete.then_some(RowKey::Remove)) else {
          return;
        };
        // A held Delete would empty a list, of which only the last removal can be undone.
        if !(key == RowKey::Remove && *repeat) {
          let shown = self.shown(tree, layout, renderer, *viewport);
          shell.publish((self.on_key)(key, shown));
        }
        shell.capture_event();
      }
      _ => {}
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

impl<'a, Message, Renderer> From<ListFocus<'a, Message, Renderer>>
  for Element<'a, Message, Theme, Renderer>
where
  Message: 'a,
  Renderer: iced::advanced::Renderer + 'a,
{
  fn from(list: ListFocus<'a, Message, Renderer>) -> Self {
    Element::new(list)
  }
}

struct FocusList {
  id: Id,
  key: RowKey,
}

impl<T> Operation<T> for FocusList {
  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
    operate(self);
  }

  fn focusable(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
    if id == Some(&self.id) {
      state.focus();
    } else {
      state.unfocus();
    }
  }

  fn custom(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
    if id == Some(&self.id)
      && let Some(pending) = state.downcast_mut::<Pending>()
    {
      pending.0 = Some(self.key);
    }
  }
}

/// Gives the focus to the list whose [`ListId::focus_id`] is `id`, which then sends `key` as if it had been typed there.
#[must_use]
pub fn focus_list<T: Send + 'static>(id: &'static str, key: RowKey) -> impl Operation<T> {
  FocusList {
    id: Id::new(id),
    key,
  }
}

/// A row to bring on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reveal {
  /// `scrollable` of the page that shows the list.
  pub page: &'static str,
  /// Container of the rows that are only built near the screen, one `pitch` apart, after `lead` rows of the list.
  pub block: &'static str,
  pub lead: usize,
  pub pitch: f32,
  pub row: RowMark,
  /// First row of the list: at the top of the page if it shows there, header included.
  pub first: bool,
}

/// New offset of a page that shows `view` pixels from `offset`, so that the row at `top` is entirely on screen.
fn revealed(offset: f32, view: f32, top: f32, height: f32, first: bool) -> Option<f32> {
  let (from, to) = ((top - RING_ROOM).max(0.0), top + height + RING_ROOM);
  let wanted = if first && to <= view {
    0.0
  } else if from < offset {
    from
  } else if to > offset + view {
    (to - view).min(from)
  } else {
    offset
  };
  ((wanted - offset).abs() > 0.5).then_some(wanted)
}

#[derive(Debug)]
struct Find {
  target: Reveal,
  row: Option<Rectangle>,
  block: Option<Rectangle>,
  /// Height shown, top of the content and offset of the page.
  page: Option<(f32, f32, f32)>,
}

impl<T: Send + 'static> Operation<T> for Find {
  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
    operate(self);
  }

  fn container(&mut self, id: Option<&widget::Id>, bounds: Rectangle) {
    if id == Some(&Id::new(self.target.block)) {
      self.block = Some(bounds);
    }
  }

  fn scrollable(
    &mut self,
    id: Option<&Id>,
    bounds: Rectangle,
    content_bounds: Rectangle,
    translation: Vector,
    _state: &mut dyn Scrollable,
  ) {
    if id == Some(&Id::new(self.target.page)) {
      self.page = Some((bounds.height, content_bounds.y, translation.y));
    }
  }

  fn custom(&mut self, _id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) {
    if state.downcast_ref::<RowMark>() == Some(&self.target.row) {
      self.row = Some(bounds);
    }
  }

  fn finish(&self) -> Outcome<T> {
    let target = self.target;
    let row = self.row.map(|row| (row.y, row.height)).or_else(|| {
      let rank = target.row.index.checked_sub(target.lead)?;
      Some((self.block?.y + rank as f32 * target.pitch, target.pitch))
    });
    let (Some((view, content, offset)), Some((top, height))) = (self.page, row) else {
      return Outcome::None;
    };
    revealed(offset, view, top - content, height, target.first).map_or(Outcome::None, |y| {
      Outcome::Chain(Box::new(operation::scrollable::scroll_to(
        Id::new(target.page),
        AbsoluteOffset {
          x: None,
          y: Some(y),
        },
      )))
    })
  }
}

/// Scrolls the page just enough to show the row, built or not.
#[must_use]
pub fn reveal<T: Send + 'static>(target: Reveal) -> impl Operation<T> {
  Find {
    target,
    row: None,
    block: None,
    page: None,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::widgets::focus::focusable;
  use iced::advanced::clipboard;
  use iced::advanced::widget::operation::focusable as ops;
  use iced::widget::{Column, space};

  #[derive(Debug, Clone, PartialEq)]
  enum Msg {
    Key(RowKey),
    Focus(bool),
  }

  type Wrapped = ListFocus<'static, Msg, ()>;

  /// Three rows of 40 px, the second one under the ring.
  fn wrapped(held: bool) -> Wrapped {
    let rows = (0..3).map(|index| {
      let mark = RowMark {
        list: ListId::History,
        index,
      };
      Element::from(focusable::<Msg, ()>(space().width(100).height(40)).list_row(mark, index == 1))
    });
    list_focus(
      ListId::History,
      held,
      Column::with_children(rows),
      |key, _| Msg::Key(key),
      |focused, _| Msg::Focus(focused),
    )
    .rows(3, 40.0)
  }

  struct Harness {
    widget: Wrapped,
    tree: Tree,
    node: layout::Node,
  }

  impl Harness {
    fn new(mut widget: Wrapped) -> Self {
      let mut tree = Tree {
        tag: tree::Tag::of::<State>(),
        state: widget.state(),
        children: widget.children(),
      };
      widget.diff(&mut tree);
      let node = widget.layout(
        &mut tree,
        &(),
        &layout::Limits::new(Size::ZERO, Size::new(100.0, 120.0)),
      );
      Self { widget, tree, node }
    }

    fn operate(&mut self, operation: &mut dyn Operation) {
      self
        .widget
        .operate(&mut self.tree, Layout::new(&self.node), &(), operation);
    }

    fn send(&mut self, event: &Event) -> (Vec<Msg>, bool) {
      let mut messages = Vec::new();
      let mut shell = Shell::new(&mut messages);
      self.widget.update(
        &mut self.tree,
        event,
        Layout::new(&self.node),
        mouse::Cursor::Available(iced::Point::new(1.0, 1.0)),
        &(),
        &mut clipboard::Null,
        &mut shell,
        &Rectangle::with_size(Size::new(100.0, 120.0)),
      );
      let captured = shell.is_event_captured();
      (messages, captured)
    }

    fn focused(&self) -> bool {
      self.tree.state.downcast_ref::<State>().focused
    }

    fn focus(&mut self) {
      self.tree.state.downcast_mut::<State>().focused = true;
    }
  }

  fn typed(name: key::Named, modifiers: keyboard::Modifiers, repeat: bool) -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
      key: keyboard::Key::Named(name),
      modified_key: keyboard::Key::Named(name),
      physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
      location: keyboard::Location::Standard,
      modifiers,
      text: None,
      repeat,
    })
  }

  fn plain(name: key::Named) -> Event {
    typed(name, keyboard::Modifiers::empty(), false)
  }

  #[derive(Default)]
  struct Count(usize);

  impl Operation for Count {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
      operate(self);
    }

    fn focusable(&mut self, _id: Option<&Id>, _bounds: Rectangle, _state: &mut dyn Focusable) {
      self.0 += 1;
    }
  }

  #[test]
  fn a_list_is_one_stop_of_tab_and_an_empty_one_is_none() {
    let mut count = Count::default();
    Harness::new(wrapped(false)).operate(&mut count);
    assert_eq!(count.0, 1);
    let mut count = Count::default();
    Harness::new(wrapped(false).rows(0, 40.0)).operate(&mut count);
    assert_eq!(count.0, 0);
    // Tab reaches it.
    let mut list = Harness::new(wrapped(false));
    let mut next = ops::focus_next::<()>();
    list.operate(&mut next);
    let Outcome::Chain(mut next) = Operation::finish(&next) else {
      panic!("expected: two-step operation");
    };
    list.operate(next.as_mut());
    assert!(list.focused());
  }

  #[test]
  fn the_focused_list_takes_the_row_keys_and_leaves_the_others() {
    let mut list = Harness::new(wrapped(true));
    assert_eq!(list.send(&plain(key::Named::ArrowDown)), (vec![], false));
    list.focus();
    assert_eq!(
      list.send(&plain(key::Named::ArrowDown)),
      (vec![Msg::Key(RowKey::Down)], true)
    );
    let repeated = typed(key::Named::End, keyboard::Modifiers::empty(), true);
    assert_eq!(list.send(&repeated), (vec![Msg::Key(RowKey::End)], true));
    // Space is play and pause, arrows with a modifier are the volume and the seek.
    assert_eq!(list.send(&plain(key::Named::Space)), (vec![], false));
    let volume = typed(key::Named::ArrowUp, keyboard::Modifiers::CTRL, false);
    assert_eq!(list.send(&volume), (vec![], false));
    // A held Delete would empty the list.
    let held = typed(key::Named::Delete, keyboard::Modifiers::empty(), true);
    assert_eq!(list.send(&held), (vec![], true));
    let backspace = list.send(&plain(key::Named::Backspace));
    assert_eq!(backspace.1, cfg!(target_os = "macos"));
  }

  #[test]
  fn a_redraw_tells_the_app_of_a_focus_it_does_not_know() {
    let redraw = Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
    let mut list = Harness::new(wrapped(false));
    assert_eq!(list.send(&redraw).0, []);
    list.focus();
    assert_eq!(list.send(&redraw).0, [Msg::Focus(true)]);
    // A click drops it, with no ring left behind.
    list.send(&Event::Mouse(mouse::Event::ButtonPressed(
      mouse::Button::Left,
    )));
    assert!(!list.focused());
    let mut list = Harness::new(wrapped(true));
    assert_eq!(list.send(&redraw).0, [Msg::Focus(false)]);
  }

  #[test]
  fn a_key_typed_outside_is_sent_on_once_by_the_list() {
    let mut list = Harness::new(wrapped(false));
    list.operate(&mut focus_list::<()>(
      ListId::History.focus_id(),
      RowKey::Down,
    ));
    assert!(list.focused());
    let redraw = Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
    assert_eq!(list.send(&redraw).0, [Msg::Key(RowKey::Down)]);
    assert_eq!(list.send(&redraw).0, [Msg::Focus(true)]);
  }

  #[test]
  fn another_page_drops_the_focus() {
    let mut list = Harness::new(wrapped(true));
    list.focus();
    wrapped(true).diff(&mut list.tree);
    assert!(list.focused());
    wrapped(true).epoch(1).diff(&mut list.tree);
    assert!(!list.focused());
  }

  #[test]
  fn a_row_is_brought_on_screen_by_the_least_scrolling() {
    // Already entirely there.
    assert_eq!(revealed(100.0, 500.0, 200.0, 60.0, false), None);
    // Above, then below: just enough, with the room of the ring.
    assert_eq!(revealed(300.0, 500.0, 200.0, 60.0, false), Some(196.0));
    assert_eq!(revealed(0.0, 500.0, 600.0, 60.0, false), Some(164.0));
    // Taller than the view: its top wins.
    assert_eq!(revealed(0.0, 40.0, 600.0, 60.0, false), Some(596.0));
  }

  #[test]
  fn the_first_row_brings_the_header_back() {
    assert_eq!(revealed(150.0, 500.0, 200.0, 60.0, true), Some(0.0));
    assert_eq!(revealed(0.0, 500.0, 200.0, 60.0, true), None);
    // A header taller than the window: the row, not the header.
    assert_eq!(revealed(0.0, 500.0, 600.0, 60.0, true), Some(164.0));
  }
}
