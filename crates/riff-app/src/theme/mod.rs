//! Material Design 3 themes.

pub mod contrast;
pub mod cover;
pub mod file;
pub mod fonts;
pub mod icons;
pub mod scheme;
pub mod tokens;

use crate::settings::{NativeSettings, ThemeMode};
use file::LoadedTheme;
use iced::Theme;
use material_colors::color::Rgb;
use material_colors::scheme::Scheme;

/// Origin of the active scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeSource {
  /// Settings accent colour, `#5247D1` by default.
  Accent,
  /// Dominant colour of the current track's cover.
  Cover(Rgb),
  /// Native theme file, by identifier.
  File(String),
}

fn style_of(settings: &NativeSettings) -> scheme::ThemeStyle {
  scheme::ThemeStyle {
    brightness: settings.theme_brightness.min(100),
    intensity: settings.theme_intensity.min(100),
    palette: scheme::PaletteStyle::parse(&settings.palette_style),
  }
}

/// Theme applied to the UI.
#[derive(Debug, Clone)]
pub struct ActiveTheme {
  pub source: ThemeSource,
  pub scheme: Scheme,
  pub dark: bool,
  pub theme: Theme,
}

impl ActiveTheme {
  fn new(source: ThemeSource, name: String, scheme: Scheme, dark: bool) -> Self {
    let theme = scheme::to_iced_theme(name, &scheme, dark);
    Self {
      source,
      scheme,
      dark,
      theme,
    }
  }

  /// The same theme in the colors of `scheme`: a step of its fade.
  #[must_use]
  pub fn in_colors(self, scheme: Scheme) -> Self {
    Self::new(self.source, self.theme.to_string(), scheme, self.dark)
  }

  /// Theme of the settings accent colour.
  #[must_use]
  pub fn from_accent(settings: &NativeSettings) -> Self {
    let dark = settings.theme_mode != ThemeMode::Light;
    let accent = settings
      .theme_accent
      .parse()
      .unwrap_or(scheme::DEFAULT_SOURCE);
    let style = style_of(settings);
    Self::new(
      ThemeSource::Accent,
      "Riff".to_string(),
      scheme::styled(accent, dark, style),
      dark,
    )
  }

  /// Cover theme, on a dark base like `Auto (album)` in Riff.
  #[must_use]
  pub fn from_cover(source: Rgb, settings: &NativeSettings) -> Self {
    let style = style_of(settings);
    Self::new(
      ThemeSource::Cover(source),
      "Pochette".to_string(),
      scheme::styled(source, true, style),
      true,
    )
  }

  /// Theme of a validated file.
  #[must_use]
  pub fn from_file(id: String, loaded: LoadedTheme) -> Self {
    Self::new(
      ThemeSource::File(id),
      loaded.name,
      loaded.scheme,
      loaded.dark,
    )
  }
}
