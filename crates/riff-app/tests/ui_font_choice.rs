//! The `Interface font` choice reaches the text: once selected, the UI fonts render with the chosen family,
//! or with Google Sans when the machine does not have it. Own process: the selection is global and set once.

use iced::widget::{container, text};
use iced::{Color, Element, Fill, Font, Settings, Size, Theme};
use iced_test::Simulator;
use riff_app::theme::fonts::{self, UiFont};
use std::fs;

#[path = "support/temp.rs"]
mod temp;

const SAMPLE: &str = "Riff Hamburgefonstiv 0123";

fn ink(font: Font) -> u64 {
  let settings = Settings {
    default_font: fonts::UI,
    fonts: fonts::bytes(),
    ..Settings::default()
  };
  let view: Element<'_, (), Theme> = container(text(SAMPLE).font(font).size(24.0))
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
  let scratch = temp::TempDir::new("font-choice-test");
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
fn the_selected_font_is_used_by_the_ui_fonts_and_a_missing_one_falls_back_to_google_sans() {
  fonts::select(UiFont::Verdana);
  // Resolved after `bytes()` has run, i.e. what `apply` saw.
  let ui = ink(fonts::UI);
  let family = if fonts::installed("Verdana") {
    "Verdana"
  } else {
    fonts::UI_FAMILY
  };
  assert_eq!(ui, ink(Font::with_name(family)));
  assert!(ui > 0, "the text must not vanish");
}
