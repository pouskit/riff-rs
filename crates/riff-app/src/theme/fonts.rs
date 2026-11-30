//! Embedded fonts: Google Sans (OFL 1.1) and Material Symbols (Apache 2.0).
//!
//! Static files per weight in `assets/fonts/`, Latin, Greek and Cyrillic subsets
//! for the text. Material Symbols only keeps `discover_tune`, the only glyph of that set Riff
//! displays (`theme::icons`); the other icons are SVGs.

use iced::Font;
use iced::font::{Family, Weight};
use std::borrow::Cow;

/// UI text family, Riff's `--font-family`.
pub const UI_FAMILY: &str = "Google Sans";
/// Icon family.
pub const ICON_FAMILY: &str = "Material Symbols Outlined";

/// Default UI font (weight 400).
pub const UI: Font = ui_weight(Weight::Normal);
/// Weight 500: playbar track title.
pub const MEDIUM: Font = ui_weight(Weight::Medium);
/// Weight 600.
pub const SEMIBOLD: Font = ui_weight(Weight::Semibold);
/// Weight 700: section titles.
pub const BOLD: Font = ui_weight(Weight::Bold);

/// `discover_tune` glyph, outlined (`FILL` 0).
pub const ICONS: Font = Font::with_name(ICON_FAMILY);

const fn ui_weight(weight: Weight) -> Font {
  Font {
    family: Family::Name(UI_FAMILY),
    weight,
    ..Font::DEFAULT
  }
}

/// Bytes of the fonts to load at startup (`iced::daemon(..).font(..)`, `Settings::fonts`).
#[must_use]
pub fn bytes() -> Vec<Cow<'static, [u8]>> {
  vec![
    Cow::Borrowed(include_bytes!("../../assets/fonts/GoogleSans-Regular.ttf")),
    Cow::Borrowed(include_bytes!("../../assets/fonts/GoogleSans-Medium.ttf")),
    Cow::Borrowed(include_bytes!("../../assets/fonts/GoogleSans-SemiBold.ttf")),
    Cow::Borrowed(include_bytes!("../../assets/fonts/GoogleSans-Bold.ttf")),
    Cow::Borrowed(include_bytes!(
      "../../assets/fonts/MaterialSymbols-Outlined.ttf"
    )),
  ]
}
