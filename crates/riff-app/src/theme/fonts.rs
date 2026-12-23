//! Embedded fonts: Google Sans (OFL 1.1) and Material Symbols (Apache 2.0).
//!
//! Static files per weight in `assets/fonts/`, Latin, Greek and Cyrillic subsets
//! for the text. Material Symbols only keeps `discover_tune`, the only glyph of that set Riff
//! displays (`theme::icons`); the other icons are SVGs.

use iced::Font;
use iced::advanced::graphics::text::cosmic_text::fontdb::Database;
use iced::font::{Family, Weight};
use std::borrow::Cow;
use std::sync::{Once, OnceLock};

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
/// Applied once per process: run again while another thread loads the fonts one by one, it would see a partial
/// Google Sans and alias the Regular face under the missing weights.
#[must_use]
pub fn bytes() -> Vec<Cow<'static, [u8]>> {
  static APPLIED: Once = Once::new();
  APPLIED.call_once(|| apply(SELECTED.get().copied().unwrap_or_default()));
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
  /// Segoe UI Variable when installed (its default optical size is Text), otherwise Segoe UI.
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
      Self::System => &["Segoe UI Variable", "Segoe UI"],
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

/// Points the generic sans-serif family, used by [`UI`] and its weights, at the chosen font, and gives it the UI
/// weights it lacks.
fn apply(choice: UiFont) {
  let family = resolve(choice, installed);
  if let Ok(mut system) = iced::advanced::graphics::text::font_system().write() {
    let db = system.raw().db_mut();
    db.set_sans_serif_family(family);
    alias_missing_weights(db, family);
  }
}

/// Weights the UI asks for: [`UI`], [`MEDIUM`], [`SEMIBOLD`], [`BOLD`].
const UI_WEIGHTS: [u16; 4] = [400, 500, 600, 700];

/// For each UI weight that `have` lacks, the weight of `have` that stands in for it, CSS style: a weight up to 500
/// looks below first, a heavier one looks above first. Nothing when `have` is empty.
fn stand_ins(have: &[u16]) -> Vec<(u16, u16)> {
  let nearest = |want: u16, lighter_first: bool| {
    let below = have.iter().copied().filter(|w| *w < want).max();
    let above = have.iter().copied().filter(|w| *w > want).min();
    if lighter_first {
      below.or(above)
    } else {
      above.or(below)
    }
  };
  UI_WEIGHTS
    .into_iter()
    .filter(|want| !have.contains(want))
    .filter_map(|want| nearest(want, want <= 500).map(|from| (want, from)))
    .collect()
}

/// A family without every UI weight (Arial has no 500 nor 600) must not let the text engine pick another family that
/// does have it: the missing weights get a copy of the nearest face of the same family, registered under that weight.
fn alias_missing_weights(db: &mut Database, family: &str) {
  let faces: Vec<_> = db
    .faces()
    .filter(|face| {
      face.style == Default::default() && face.families.iter().any(|(name, _)| name == family)
    })
    .cloned()
    .collect();
  let Some(regular) = faces.iter().find(|face| face.weight.0 == 400) else {
    return;
  };
  let same_width: Vec<_> = faces
    .iter()
    .filter(|face| face.stretch == regular.stretch)
    .collect();
  let have: Vec<u16> = same_width.iter().map(|face| face.weight.0).collect();
  for (want, from) in stand_ins(&have) {
    if let Some(face) = same_width.iter().find(|face| face.weight.0 == from) {
      let mut copy = (*face).clone();
      copy.weight.0 = want;
      db.push_face_info(copy);
    }
  }
}

/// The embedded fonts, loaded before a test measures a text: a load by another test would change it midway.
#[cfg(test)]
pub(crate) fn load_for_tests() {
  static LOADED: Once = Once::new();
  LOADED.call_once(|| {
    let bytes = bytes();
    let mut system = iced::advanced::graphics::text::font_system()
      .write()
      .expect("font system");
    for font in bytes {
      system.load_font(font);
    }
  });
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
    assert_eq!(resolve(UiFont::System, |_| true), "Segoe UI Variable");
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

  #[test]
  fn a_missing_weight_is_stood_in_by_the_nearest_one_css_style() {
    // Arial, Verdana: regular and bold only.
    assert_eq!(stand_ins(&[400, 700]), [(500, 400), (600, 700)]);
    // Segoe UI: no 500.
    assert_eq!(stand_ins(&[300, 400, 600, 700]), [(500, 400)]);
    // A single face: everything falls on it.
    assert_eq!(stand_ins(&[400]), [(500, 400), (600, 400), (700, 400)]);
    // Complete family (Google Sans): nothing to add.
    assert!(stand_ins(&[400, 500, 600, 700]).is_empty());
    assert!(stand_ins(&[]).is_empty());
  }

  /// Each system family must be named as the font database reports it, or `resolve` silently falls back
  /// ("Segoe UI Variable Text" is an instance name, so System never used Segoe UI Variable). Checked
  /// against the font files present, so a machine without one of them skips only that one.
  #[cfg(windows)]
  #[test]
  fn system_families_match_the_names_of_their_font_files() {
    const FILES: [(&str, &str); 5] = [
      ("Segoe UI Variable", "SegUIVar.ttf"),
      ("Segoe UI", "segoeui.ttf"),
      ("Bahnschrift", "bahnschrift.ttf"),
      ("Arial", "arial.ttf"),
      ("Verdana", "verdana.ttf"),
    ];
    for font in UiFont::ALL {
      for family in font
        .families()
        .iter()
        .filter(|family| **family != UI_FAMILY)
      {
        assert!(
          FILES.iter().any(|(name, _)| name == family),
          "{family}: add its font file to FILES"
        );
      }
    }
    let fonts = std::path::Path::new(&std::env::var("WINDIR").unwrap_or_default()).join("Fonts");
    for (family, file) in FILES {
      let path = fonts.join(file);
      if !path.exists() {
        continue;
      }
      let mut db = Database::new();
      db.load_font_file(&path).unwrap();
      assert!(
        db.faces()
          .any(|face| face.families.iter().any(|(name, _)| name == family)),
        "{} does not report the family {family}",
        path.display()
      );
    }
  }

  /// The UI fonts go through the generic family that `apply` repoints: they must not name a family.
  #[test]
  fn the_ui_fonts_use_the_generic_family() {
    for font in [UI, MEDIUM, SEMIBOLD, BOLD] {
      assert_eq!(font.family, Family::SansSerif);
    }
  }
}
