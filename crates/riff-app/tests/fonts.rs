//! Real rendering of the embedded fonts: each Google Sans weight must leave more ink than the previous one,
//! and the icons (tinted SVG, Material glyph) must draw (no empty box, no fallback to another font).

use iced::widget::{column, container, row, space, text};
use iced::{Color, Element, Fill, Font, Settings, Size, Theme};
use iced_test::Simulator;
use riff_app::theme::{fonts, icons};
use std::fs;

#[path = "support/temp.rs"]
mod temp;

const SAMPLE: &str = "Riff Hamburgefonstiv 0123";

/// Renders `view` off-screen in a window of `size` and returns the image.
fn render(view: Element<'_, (), Theme>, size: Size) -> image::RgbaImage {
  let settings = Settings {
    default_font: fonts::UI,
    fonts: fonts::bytes(),
    ..Settings::default()
  };
  let mut simulator = Simulator::with_size(settings, size, view);
  let snapshot = simulator.snapshot(&Theme::Dark).expect("capture");
  let scratch = temp::TempDir::new("fonts-test");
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
  image::open(&path).expect("read PNG").into_rgba8()
}

/// Image of a view on a black background whose text is `color`.
fn shot(view: Element<'_, (), Theme>, color: Color) -> image::RgbaImage {
  shot_sized(view, color, Size::new(420.0, 60.0))
}

fn shot_sized(view: Element<'_, (), Theme>, color: Color, size: Size) -> image::RgbaImage {
  let view = container(view)
    .width(Fill)
    .height(Fill)
    .style(move |_| {
      container::Style::default()
        .background(Color::BLACK)
        .color(color)
    })
    .into();
  render(view, size)
}

/// Sum of a channel (0 red, 1 green) of a view on a black background whose text is `color`.
fn channel(view: Element<'_, (), Theme>, color: Color, index: usize) -> u64 {
  shot(view, color)
    .pixels()
    .map(|pixel| u64::from(pixel[index]))
    .sum()
}

/// Ink (sum of the differences from the black background) of a text rendered in white on black.
fn ink(content: &str, font: Font, size: f32) -> u64 {
  let view: Element<'_, (), Theme> = text(content.to_string()).font(font).size(size).into();
  channel(view, Color::WHITE, 0)
}

#[test]
fn the_four_google_sans_weights_render_with_growing_ink() {
  let weights =
    [fonts::UI, fonts::MEDIUM, fonts::SEMIBOLD, fonts::BOLD].map(|font| ink(SAMPLE, font, 24.0));
  assert!(
    weights.windows(2).all(|pair| pair[0] < pair[1]),
    "ink must grow with the weight: {weights:?}"
  );
}

/// The UI fonts name no family: loading the fonts must point the generic one at Google Sans by default.
#[test]
fn the_ui_font_resolves_to_google_sans_by_default() {
  let ui = ink(SAMPLE, fonts::UI, 24.0);
  let named = ink(SAMPLE, Font::with_name(fonts::UI_FAMILY), 24.0);
  assert_eq!(ui, named);
}

#[test]
fn the_embedded_font_replaces_the_system_one() {
  let google = ink(SAMPLE, fonts::UI, 24.0);
  let system = ink(SAMPLE, Font::with_name("Segoe UI"), 24.0);
  assert_ne!(google, system);
}

#[test]
fn the_material_symbols_subset_draws_discover_tune() {
  let view: Element<'_, (), Theme> = icons::glyph_px(icons::DISCOVER_TUNE, 24.0);
  assert!(channel(view, Color::WHITE, 0) > 0);
}

/// One render for all the icons: a render each took 31 s. The last cell stays empty on purpose, it proves that a
/// missing icon would be seen.
#[test]
fn every_svg_icon_draws() {
  const CELL: u32 = 32;
  const COLUMNS: usize = 16;
  let cells: Vec<Option<&str>> = icons::all().map(Some).chain([None]).collect();
  let grid = column(cells.chunks(COLUMNS).map(|line| {
    row(line.iter().map(|key| {
      let icon: Element<'_, (), Theme> =
        key.map_or_else(|| space().into(), |key| icons::glyph_px(key, 24.0));
      container(icon).center(CELL as f32).into()
    }))
    .into()
  }));
  let lines = cells.len().div_ceil(COLUMNS) as u32;
  let size = Size::new((COLUMNS as u32 * CELL) as f32, (lines * CELL) as f32);
  let image = shot_sized(grid.into(), Color::WHITE, size);
  // The capture may be larger than the window (scale factor).
  let side = image.width() / COLUMNS as u32;
  assert_eq!(image.height(), side * lines, "square cells");
  let ink = |index: usize| -> u64 {
    let (x, y) = ((index % COLUMNS) as u32, (index / COLUMNS) as u32);
    image::imageops::crop_imm(&image, x * side, y * side, side, side)
      .to_image()
      .pixels()
      .map(|pixel| u64::from(pixel[0]))
      .sum()
  };
  let empty: Vec<Option<&str>> = (0..cells.len())
    .filter(|&index| ink(index) == 0)
    .map(|index| cells[index])
    .collect();
  println!("{} icons checked", cells.len() - 1);
  assert_eq!(empty, [None], "only the last cell must be empty");
}

#[test]
fn a_tinted_svg_icon_takes_the_text_color_and_its_opacity() {
  let draw = |color, index| {
    let view: Element<'_, (), Theme> = icons::glyph_px(icons::SETTINGS, 24.0);
    channel(view, color, index)
  };
  let red = Color::from_rgb(1.0, 0.0, 0.0);
  assert!(draw(red, 0) > 0);
  assert_eq!(draw(red, 1), 0, "no color other than the text color");
  let half = draw(Color { a: 0.5, ..red }, 0);
  assert!(half > 0 && half < draw(red, 0));
}

/// The house of "Home" follows the text like its neighbours; only the marks of other services keep their colors.
#[test]
fn a_brand_mark_keeps_its_own_colors_and_the_home_icon_does_not() {
  let draw = |glyph, color| shot(icons::glyph_px(glyph, 48.0), color);
  let red = Color::from_rgb(1.0, 0.0, 0.0);
  assert!(draw(icons::HOME, Color::WHITE) != draw(icons::HOME, red));
  let white = draw(icons::PROMO_YTMUSIC, Color::WHITE);
  assert!(
    white == draw(icons::PROMO_YTMUSIC, red),
    "the mark is not tinted"
  );
  assert!(
    white
      .pixels()
      .any(|pixel| pixel[1] != pixel[0] || pixel[2] != pixel[0]),
    "the mark has colors"
  );
}
