//! Embedded fonts: Google Sans (OFL 1.1) and Material Symbols (Apache 2.0).
//!
//! Static files per weight in `assets/fonts/`, Latin, Greek and Cyrillic subsets
//! for the text. Material Symbols only keeps `discover_tune`, the only glyph of that set Riff
//! displays (`theme::icons`); the other icons are SVGs.

use iced::Font;
use iced::font::{Family, Weight};
use std::borrow::Cow;
use std::sync::OnceLock;

/// Embedded UI family, Riff's `--font-family`; the default of [`UiFont`].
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

/// The UI fonts use the generic sans-serif family, which [`apply`] points at the chosen font at startup.
const fn ui_weight(weight: Weight) -> Font {
  Font {
    family: Family::SansSerif,
    weight,
    ..Font::DEFAULT
  }
}

/// Bytes of the fonts to load at startup (`iced::daemon(..).font(..)`, `Settings::fonts`).
/// Also points the generic sans-serif family at the font chosen with [`select`] (Google Sans if none):
/// every entry point that loads the fonts, tests included, gets a UI font that resolves.
#[must_use]
pub fn bytes() -> Vec<Cow<'static, [u8]>> {
  apply(SELECTED.get().copied().unwrap_or_default());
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

/// Choice of the `Interface font` setting. Unknown stored values give the default (last, for `serde(other)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UiFont {
  /// Segoe UI Variable Text when installed, otherwise Segoe UI.
  System,
  SegoeUi,
  Bahnschrift,
  Arial,
  Verdana,
  #[default]
  #[serde(other)]
  GoogleSans,
}

impl UiFont {
  pub const ALL: [Self; 6] = [
    Self::GoogleSans,
    Self::System,
    Self::SegoeUi,
    Self::Bahnschrift,
    Self::Arial,
    Self::Verdana,
  ];

  /// Value stored in the settings file.
  #[must_use]
  pub const fn key(self) -> &'static str {
    match self {
      Self::GoogleSans => "google-sans",
      Self::System => "system",
      Self::SegoeUi => "segoe-ui",
      Self::Bahnschrift => "bahnschrift",
      Self::Arial => "arial",
      Self::Verdana => "verdana",
    }
  }

  /// Unknown value: `None`.
  #[must_use]
  pub fn parse(value: &str) -> Option<Self> {
    Self::ALL.into_iter().find(|font| font.key() == value)
  }

  /// Families tried in order. [`UI_FAMILY`] is always available, being embedded.
  const fn families(self) -> &'static [&'static str] {
    match self {
      Self::GoogleSans => &[UI_FAMILY],
      Self::System => &["Segoe UI Variable Text", "Segoe UI"],
      Self::SegoeUi => &["Segoe UI"],
      Self::Bahnschrift => &["Bahnschrift"],
      Self::Arial => &["Arial"],
      Self::Verdana => &["Verdana"],
    }
  }
}

/// Family to use for `choice`: the first installed one, otherwise [`UI_FAMILY`] so that text never disappears.
#[must_use]
pub fn resolve(choice: UiFont, installed: impl Fn(&str) -> bool) -> &'static str {
  choice
    .families()
    .iter()
    .copied()
    .find(|family| *family == UI_FAMILY || installed(family))
    .unwrap_or(UI_FAMILY)
}

static SELECTED: OnceLock<UiFont> = OnceLock::new();

/// Records the font chosen in the settings, for [`bytes`] to apply. Call once at startup; later calls are ignored,
/// the font system caches its matches.
pub fn select(choice: UiFont) {
  let _ = SELECTED.set(choice);
}

/// Is a family present in the font database (system fonts and loaded ones)?
#[must_use]
pub fn installed(name: &str) -> bool {
  iced::advanced::graphics::text::font_system()
    .write()
    .is_ok_and(|mut system| {
      system
        .raw()
        .db()
        .faces()
        .any(|face| face.families.iter().any(|(family, _)| family == name))
    })
}

/// Points the generic sans-serif family, used by [`UI`] and its weights, at the chosen font.
fn apply(choice: UiFont) {
  let family = resolve(choice, installed);
  if let Ok(mut system) = iced::advanced::graphics::text::font_system().write() {
    system.raw().db_mut().set_sans_serif_family(family);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_installed_font_is_chosen_as_is() {
    assert_eq!(resolve(UiFont::Verdana, |_| true), "Verdana");
    assert_eq!(
      resolve(UiFont::Bahnschrift, |name| name == "Bahnschrift"),
      "Bahnschrift"
    );
  }

  #[test]
  fn a_missing_font_falls_back_to_the_embedded_one() {
    for font in UiFont::ALL {
      assert_eq!(resolve(font, |_| false), UI_FAMILY, "{font:?}");
    }
  }

  #[test]
  fn the_embedded_font_needs_no_lookup() {
    assert_eq!(
      resolve(UiFont::GoogleSans, |_| panic!("no lookup")),
      UI_FAMILY
    );
  }

  #[test]
  fn the_system_font_prefers_the_variable_segoe_then_plain_segoe() {
    assert_eq!(resolve(UiFont::System, |_| true), "Segoe UI Variable Text");
    assert_eq!(
      resolve(UiFont::System, |name| name == "Segoe UI"),
      "Segoe UI"
    );
  }

  #[test]
  fn keys_round_trip_and_an_unknown_one_is_refused() {
    for font in UiFont::ALL {
      assert_eq!(UiFont::parse(font.key()), Some(font));
    }
    assert_eq!(UiFont::parse("comic-sans"), None);
    assert_eq!(UiFont::default(), UiFont::GoogleSans);
  }

  /// The UI fonts go through the generic family that `apply` repoints: they must not name a family.
  #[test]
  fn the_ui_fonts_use_the_generic_family() {
    for font in [UI, MEDIUM, SEMIBOLD, BOLD] {
      assert_eq!(font.family, Family::SansSerif);
    }
  }
}
