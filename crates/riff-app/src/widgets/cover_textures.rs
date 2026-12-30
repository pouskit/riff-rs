//! Sizeless widget at the head of a window: gives the covers their texture before the rest of the view uses them.

use crate::images::{ImageCache, UPLOADS_AT_START, UPLOADS_PER_FRAME};
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, image as advanced_image, mouse, renderer};
use iced::widget::image::Handle;
use iced::{Element, Event, Length, Rectangle, Size, window};
use std::sync::atomic::{AtomicU64, Ordering};

struct State {
  /// Tells the renderer of this window from the one of a window opened later.
  window: u64,
  /// Covers that may still be sent before the next frame: the view may be built more than once between two.
  left: usize,
}

struct CoverTextures<'a> {
  images: &'a ImageCache,
}

/// Sends the covers of `images` that have no texture yet, [`UPLOADS_PER_FRAME`] at most between two frames.
pub fn cover_textures<'a, Message: 'a, Theme: 'a, Renderer>(
  images: &'a ImageCache,
) -> Element<'a, Message, Theme, Renderer>
where
  Renderer: advanced_image::Renderer<Handle = Handle> + 'a,
{
  Element::new(CoverTextures { images })
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for CoverTextures<'_>
where
  Renderer: advanced_image::Renderer<Handle = Handle>,
{
  fn tag(&self) -> tree::Tag {
    tree::Tag::of::<State>()
  }

  fn state(&self) -> tree::State {
    static WINDOWS: AtomicU64 = AtomicU64::new(0);
    tree::State::new(State {
      window: WINDOWS.fetch_add(1, Ordering::Relaxed),
      left: UPLOADS_AT_START,
    })
  }

  fn size(&self) -> Size<Length> {
    // A column leaves out a child of a fixed size of 0.
    Size::new(Length::Shrink, Length::Shrink)
  }

  fn layout(
    &mut self,
    tree: &mut Tree,
    renderer: &Renderer,
    _limits: &layout::Limits,
  ) -> layout::Node {
    let state = tree.state.downcast_mut::<State>();
    state.left -= self.images.upload(renderer, state.window, state.left);
    layout::Node::new(Size::ZERO)
  }

  fn update(
    &mut self,
    tree: &mut Tree,
    event: &Event,
    _layout: Layout<'_>,
    _cursor: mouse::Cursor,
    _renderer: &Renderer,
    _clipboard: &mut dyn Clipboard,
    _shell: &mut Shell<'_, Message>,
    _viewport: &Rectangle,
  ) {
    if let Event::Window(window::Event::RedrawRequested(_)) = event {
      tree.state.downcast_mut::<State>().left = UPLOADS_PER_FRAME;
    }
  }

  fn draw(
    &self,
    _tree: &Tree,
    _renderer: &mut Renderer,
    _theme: &Theme,
    _style: &renderer::Style,
    _layout: Layout<'_>,
    _cursor: mouse::Cursor,
    _viewport: &Rectangle,
  ) {
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::images::{Decoded, ImageKey, SIZE_ROW, pack};
  use iced::advanced::renderer::Headless;
  use iced::widget::{column, image};
  use iced::{Color, Font, Pixels, Renderer, Theme};
  use iced_test::runtime::user_interface::{Cache, UserInterface};
  use std::time::Instant;

  const RED: [u8; 4] = [200, 40, 30, 255];

  fn new_renderer() -> Renderer {
    let backend = std::env::var("ICED_TEST_BACKEND").ok();
    let renderer = Renderer::new(Font::DEFAULT, Pixels(16.0), backend.as_deref());
    iced_test::futures::futures::executor::block_on(renderer).expect("test render engine")
  }

  fn key(index: usize) -> ImageKey {
    ImageKey::new(&index.to_string(), SIZE_ROW)
  }

  fn insert(images: &mut ImageCache, index: usize) {
    let decoded = Decoded {
      width: SIZE_ROW,
      height: SIZE_ROW,
      rgba: RED.repeat((SIZE_ROW * SIZE_ROW) as usize),
    };
    let jpeg = pack(&decoded, SIZE_ROW);
    assert!(jpeg.is_some());
    images.insert_packed(key(index), decoded, jpeg);
  }

  /// Builds the view of a window that shows one cover, draws it `frames` times, and returns the pixel in the middle.
  fn show(
    images: &ImageCache,
    index: usize,
    renderer: &mut Renderer,
    cache: Cache,
    frames: usize,
  ) -> ([u8; 4], Cache) {
    let cover = image(images.get(&key(index)).unwrap().clone())
      .width(20)
      .height(20);
    let view: Element<'_, (), Theme, Renderer> = column![cover_textures(images), cover].into();
    let mut ui = UserInterface::build(view, Size::new(20.0, 20.0), cache, renderer);
    let mut middle = [0; 4];
    for _ in 0..frames {
      let redraw = Event::Window(window::Event::RedrawRequested(Instant::now()));
      let _ = ui.update(
        &[redraw],
        mouse::Cursor::Unavailable,
        renderer,
        &mut iced::advanced::clipboard::Null,
        &mut Vec::new(),
      );
      let style = renderer::Style {
        text_color: Color::BLACK,
      };
      ui.draw(renderer, &Theme::Dark, &style, mouse::Cursor::Unavailable);
      let shot = renderer.screenshot(Size::new(20, 20), 1.0, Color::BLACK);
      middle.copy_from_slice(&shot[(10 * 20 + 10) * 4..][..4]);
    }
    (middle, ui.into_cache())
  }

  fn assert_red(pixel: [u8; 4], when: &str) {
    let near = pixel.iter().zip(RED).all(|(a, b)| a.abs_diff(b) <= 4);
    assert!(near, "{when}: {pixel:?}");
  }

  #[test]
  fn a_cover_is_drawn_at_every_step_of_the_life_of_its_pixels() {
    let mut images = ImageCache::default();
    insert(&mut images, 0);
    insert(&mut images, 1);
    let mut renderer = new_renderer();
    let (pixel, cache) = show(&images, 0, &mut renderer, Cache::default(), 1);
    assert_red(pixel, "first frame");
    let id = images.get(&key(0)).unwrap().id();
    images.request(&[], Instant::now());
    for index in 0..2 {
      let handle = images.get(&key(index));
      assert!(matches!(handle, Some(Handle::Bytes(..))), "no pixels left");
    }
    assert_eq!(images.get(&key(0)).unwrap().id(), id);
    let (pixel, cache) = show(&images, 0, &mut renderer, cache, 3);
    assert_red(pixel, "from its texture");
    // Never drawn so far, and other images made iced sort out its textures meanwhile.
    insert(&mut images, 2);
    let (_, cache) = show(&images, 2, &mut renderer, cache, 3);
    let (pixel, _) = show(&images, 1, &mut renderer, cache, 1);
    assert_red(pixel, "back on its page");
    let mut reopened = new_renderer();
    let (pixel, _) = show(&images, 0, &mut reopened, Cache::default(), 1);
    assert_red(pixel, "first frame of a new window");
  }

  #[test]
  fn a_frame_sends_a_bounded_number_of_covers() {
    let mut images = ImageCache::default();
    let count = UPLOADS_PER_FRAME + 3;
    let mut renderer = new_renderer();
    let without_pixels = |images: &mut ImageCache| {
      images.request(&[], Instant::now());
      let packed = |index: &usize| matches!(images.get(&key(*index)), Some(Handle::Bytes(..)));
      (0..2 * count).filter(packed).count()
    };
    (0..count).for_each(|index| insert(&mut images, index));
    let (_, cache) = show(&images, 0, &mut renderer, Cache::default(), 1);
    assert_eq!(without_pixels(&mut images), count, "a window that opens");
    (count..2 * count).for_each(|index| insert(&mut images, index));
    // Two views before the frame count as one.
    let (_, cache) = show(&images, 0, &mut renderer, cache, 0);
    let (_, mut cache) = show(&images, 0, &mut renderer, cache, 0);
    assert_eq!(without_pixels(&mut images), count + UPLOADS_PER_FRAME);
    for index in 0..2 * count {
      let (pixel, kept) = show(&images, index, &mut renderer, cache, 1);
      assert_red(pixel, "sent or not");
      cache = kept;
    }
    assert_eq!(without_pixels(&mut images), 2 * count);
  }
}
