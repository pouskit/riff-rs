//! A test that loads the fonts while another one has only loaded part of them must still get the four weights.
//! Own process: the font system is global and this test needs it with Google Sans half loaded.

use iced::widget::{container, text};
use iced::{Color, Element, Fill, Settings, Size, Theme};
use iced_test::Simulator;
use riff_app::theme::fonts;
use std::borrow::Cow;
use std::fs;

#[path = "support/temp.rs"]
mod temp;

fn ink(font: iced::Font) -> u64 {
  let settings = Settings {
    default_font: fonts::UI,
    fonts: fonts::bytes(),
    ..Settings::default()
  };
  let view: Element<'_, (), Theme> =
    container(text("Riff Hamburgefonstiv 0123").font(font).size(24.0))
      .width(Fill)
      .height(Fill)
      .style(|_| {
        container::Style::default()
          .background(Color::BLACK)
          .color(Color::WHITE)
      })
      .into();
  let mut simulator = Simulator::with_size(settings, Size::new(420.0, 60.0), view);
  let snapshot = simulator.snapshot(&Theme::Dark).expect("capture");
  let scratch = temp::TempDir::new("font-partial-test");
  assert!(
    snapshot
      .matches_image(scratch.join("shot.png"))
      .expect("PNG")
  );
  let path = fs::read_dir(&scratch)
    .expect("read")
    .filter_map(Result::ok)
    .map(|entry| entry.path())
    .find(|path| path.extension().is_some_and(|ext| ext == "png"))
    .expect("PNG produced");
  image::open(&path)
    .expect("read PNG")
    .into_rgba8()
    .pixels()
    .map(|pixel| u64::from(pixel[0]))
    .sum()
}

#[test]
fn loading_the_fonts_again_over_a_partial_google_sans_keeps_the_four_weights() {
  let all = fonts::bytes();
  // What another test's simulator leaves between two `load_font` calls: Regular only.
  iced::advanced::graphics::text::font_system()
    .write()
    .expect("font system")
    .load_font(Cow::clone(&all[0]));
  let weights = [fonts::UI, fonts::MEDIUM, fonts::SEMIBOLD, fonts::BOLD].map(ink);
  assert!(
    weights.windows(2).all(|pair| pair[0] < pair[1]),
    "ink must grow with the weight: {weights:?}"
  );
}
