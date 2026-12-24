//! One implementation per platform. Only Windows is compiled and tested on the development machine.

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

/// Country of the system as two capital letters, `None` when it says none. Blocking.
#[must_use]
pub fn system_region() -> Option<String> {
  #[cfg(windows)]
  {
    windows::geo_name().and_then(|name| country_code(&name))
  }
  #[cfg(not(windows))]
  {
    let variable = |name| std::env::var(name).ok();
    region_from([variable("LC_ALL"), variable("LANG")], || {
      #[cfg(target_os = "macos")]
      {
        macos::apple_locale()
      }
      #[cfg(not(target_os = "macos"))]
      {
        None
      }
    })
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

/// The first locale that names a country, else the one of `last`, asked only then.
#[cfg(any(not(windows), test))]
fn region_from(
  locales: [Option<String>; 2],
  last: impl FnOnce() -> Option<String>,
) -> Option<String> {
  locales
    .iter()
    .flatten()
    .find_map(|locale| region_of(locale))
    .or_else(|| region_of(&last()?))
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
  fn the_variables_come_before_the_system_setting() {
    let text = |value: &str| Some(value.to_string());
    let asked = || text("it_IT");
    assert_eq!(
      region_from([text("fr_BE"), text("de_DE")], asked),
      text("BE")
    );
    assert_eq!(region_from([text("C"), text("de_DE")], asked), text("DE"));
    assert_eq!(region_from([None, text("")], asked), text("IT"));
    assert_eq!(region_from([None, None], || None), None);
  }
}
