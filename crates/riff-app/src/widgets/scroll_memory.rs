//! Scroll positions of a window, read before it closes and given back to the one that replaces it.

use iced::advanced::widget::operation::scrollable::{AbsoluteOffset, Scrollable};
use iced::advanced::widget::operation::{Operation, Outcome};
use iced::advanced::widget::{self, operate};
use iced::{Rectangle, Task, Vector};

/// Offsets of every scrollable, in the order the view builds them: the same state gives the same order.
pub type Offsets = Vec<Vector>;

struct Read(Offsets);

impl Operation<Offsets> for Read {
  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Offsets>)) {
    operate(self);
  }

  fn scrollable(
    &mut self,
    _id: Option<&widget::Id>,
    _bounds: Rectangle,
    _content: Rectangle,
    translation: Vector,
    _state: &mut dyn Scrollable,
  ) {
    self.0.push(translation);
  }

  fn finish(&self) -> Outcome<Offsets> {
    Outcome::Some(self.0.clone())
  }
}

struct Restore {
  offsets: Offsets,
  next: usize,
}

impl<T> Operation<T> for Restore {
  fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
    operate(self);
  }

  fn scrollable(
    &mut self,
    _id: Option<&widget::Id>,
    _bounds: Rectangle,
    _content: Rectangle,
    _translation: Vector,
    state: &mut dyn Scrollable,
  ) {
    if let Some(offset) = self.offsets.get(self.next)
      && *offset != Vector::ZERO
    {
      state.scroll_to(AbsoluteOffset {
        x: Some(offset.x),
        y: Some(offset.y),
      });
    }
    self.next += 1;
  }
}

/// Reads the offsets of the open windows.
pub fn read() -> Task<Offsets> {
  operate(Read(Vec::new()))
}

/// Puts back what [`read`] gave.
pub fn restore<T: Send + 'static>(offsets: Offsets) -> Task<T> {
  operate(Restore { offsets, next: 0 })
}

#[cfg(test)]
mod tests {
  use super::*;
  use iced::advanced::widget::Tree;
  use iced::advanced::{Layout, layout};
  use iced::widget::{column, scrollable, space};
  use iced::{Element, Size};

  fn page<'a>() -> Element<'a, (), iced::Theme, ()> {
    let tall = || scrollable(space().height(1000.0)).height(100.0);
    column![tall(), tall(), tall()].into()
  }

  fn run<T>(tree: &mut Tree, page: &mut Element<'_, (), iced::Theme, ()>, op: &mut dyn Operation<T>)
  where
    T: 'static,
  {
    let node = page.as_widget_mut().layout(
      tree,
      &(),
      &layout::Limits::new(Size::ZERO, Size::new(200.0, 400.0)),
    );
    let mut boxed = operation_black_box(op);
    page
      .as_widget_mut()
      .operate(tree, Layout::new(&node), &(), &mut boxed);
  }

  use iced::advanced::widget::operation::black_box as operation_black_box;

  #[test]
  fn a_new_window_takes_the_positions_of_the_closed_one() {
    let (mut old, mut first) = (page(), Tree::empty());
    first.diff(old.as_widget());
    let set = vec![
      Vector::ZERO,
      Vector::new(0.0, 340.0),
      Vector::new(0.0, 20.0),
    ];
    run::<()>(
      &mut first,
      &mut old,
      &mut Restore {
        offsets: set.clone(),
        next: 0,
      },
    );
    let mut read = Read(Vec::new());
    run(&mut first, &mut old, &mut read);
    assert_eq!(read.0, set);
    let (mut new, mut second) = (page(), Tree::empty());
    second.diff(new.as_widget());
    run::<()>(
      &mut second,
      &mut new,
      &mut Restore {
        offsets: read.0,
        next: 0,
      },
    );
    let mut again = Read(Vec::new());
    run(&mut second, &mut new, &mut again);
    assert_eq!(again.0, set);
  }
}
