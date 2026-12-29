//! One implementation per platform. Only Windows is compiled and tested on the development machine.

use crate::window::WindowBounds;

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
mod windows_host;
#[cfg(windows)]
pub mod windows_shell;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(unix)]
pub mod unix;

#[cfg(windows)]
pub use windows_host::spawn;

#[cfg(target_os = "linux")]
pub use linux::spawn;

#[cfg(target_os = "macos")]
pub use macos::spawn;

/// Stable identifier of the current user, used in the local channel name.
pub fn user_id() -> String {
  #[cfg(windows)]
  let id = windows::user_id();
  #[cfg(unix)]
  let id = unix::user_id();
  id.unwrap_or_else(|error| {
    tracing::warn!(%error, "user identifier not found, fallback name");
    "user".to_string()
  })
}

/// System "reduce motion" preference. Windows: inverted `SPI_GETCLIENTAREAANIMATION`; elsewhere, animations on.
pub fn prefers_reduced_motion() -> bool {
  #[cfg(windows)]
  {
    !windows::client_area_animations()
  }
  #[cfg(not(windows))]
  {
    false
  }
}

/// Work area of the main screen for a window that can no longer be reached: its title bar is on no screen (monitor
/// unplugged since). `None`: nothing to do. In physical pixels, once the event loop exists (DPI awareness).
#[must_use]
pub fn rescue_area(bounds: WindowBounds) -> Option<WindowBounds> {
  #[cfg(windows)]
  {
    if windows::title_bar_on_screen(bounds) {
      return None;
    }
    let [left, top, right, bottom] = windows::work_area(None);
    Some(WindowBounds {
      x: left,
      y: top,
      width: right.abs_diff(left),
      height: bottom.abs_diff(top),
    })
  }
  #[cfg(not(windows))]
  {
    let _ = bounds;
    None
  }
}

/// Country of the system as two capital letters, `None` when it says none. Blocking.
#[must_use]
pub fn system_region() -> Option<String> {
  #[cfg(windows)]
  {
    windows::geo_name().and_then(|name| country_code(&name))
  }
  #[cfg(not(windows))]
  {
    // On macOS the variables come from the terminal, not from the choice of the user.
    #[cfg(target_os = "macos")]
    let chosen = macos::apple_locale();
    #[cfg(not(target_os = "macos"))]
    let chosen = None;
    let variable = |name| std::env::var(name).ok();
    region_from([chosen, variable("LC_ALL"), variable("LANG")])
  }
}

/// `fr`, `FR`: a country code. `001`, the whole world, is none.
fn country_code(text: &str) -> Option<String> {
  (text.len() == 2 && text.bytes().all(|c| c.is_ascii_alphabetic()))
    .then(|| text.to_ascii_uppercase())
}

/// The country of a locale such as `fr_FR.UTF-8`, `zh-Hans_CN` or `en_US@currency=EUR`.
#[cfg(any(not(windows), test))]
fn region_of(locale: &str) -> Option<String> {
  let name = locale.trim().split(['.', '@']).next()?;
  name.split(['_', '-']).skip(1).find_map(country_code)
}

/// The first locale that names a country.
#[cfg(any(not(windows), test))]
fn region_from(locales: [Option<String>; 3]) -> Option<String> {
  locales
    .iter()
    .flatten()
    .find_map(|locale| region_of(locale))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_country_of_a_locale_is_read() {
    for (locale, country) in [
      ("fr_FR.UTF-8", Some("FR")),
      ("fr-ch", Some("CH")),
      ("zh-Hans_CN", Some("CN")),
      ("en_US@currency=EUR", Some("US")),
      (" de_DE\n", Some("DE")),
      ("C", None),
      ("C.UTF-8", None),
      ("POSIX", None),
      ("", None),
      ("001", None),
      ("en_001", None),
      ("fr", None),
    ] {
      assert_eq!(region_of(locale).as_deref(), country, "{locale}");
    }
  }

  #[test]
  fn the_setting_of_the_user_comes_before_the_variables() {
    let text = |value: &str| Some(value.to_string());
    let of = |chosen, all, lang| region_from([chosen, all, lang]);
    assert_eq!(of(text("en_FR"), None, text("en_NZ.UTF-8")), text("FR"));
    assert_eq!(of(None, text("fr_BE"), text("de_DE")), text("BE"));
    assert_eq!(of(text("en"), text("C"), text("de_DE")), text("DE"));
    assert_eq!(of(None, None, text("")), None);
  }
}
