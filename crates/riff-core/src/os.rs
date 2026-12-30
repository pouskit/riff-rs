//! Opening of folders and URLs by the system.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// `explorer` on this path, always quoted: it splits an unquoted one at its commas. A Windows path holds no quote.
/// Made absolute: `explorer` takes a `/` for the start of an option.
#[cfg(windows)]
fn explorer(path: &Path) -> Command {
  use std::os::windows::process::CommandExt;
  let short = without_verbatim_prefix(path);
  let mut quoted = std::ffi::OsString::from("\"");
  quoted.push(std::path::absolute(short).as_deref().unwrap_or(short));
  quoted.push("\"");
  let mut command = Command::new("explorer");
  command.raw_arg(quoted);
  command
}

pub fn open_folder(path: &Path) {
  let _ = fs::create_dir_all(path);
  #[cfg(target_os = "windows")]
  {
    let _ = explorer(path).spawn();
  }
  #[cfg(target_os = "macos")]
  {
    let _ = Command::new("open").arg(path).spawn();
  }
  #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
  {
    let _ = Command::new("xdg-open").arg(path).spawn();
  }
}

/// `\\?\C:\…` to `C:\…`: `explorer` may refuse the verbatim form, which `RIFF_DATA_DIR` can carry. Other verbatim
/// paths (`UNC`, volumes) have no such short form.
#[cfg(any(windows, test))]
fn without_verbatim_prefix(path: &Path) -> &Path {
  path
    .to_str()
    .and_then(|text| text.strip_prefix(r"\\?\"))
    .filter(|rest| matches!(rest.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic()))
    .map_or(path, Path::new)
}

/// An existing regular `.txt` file: nothing else is handed to the system.
fn is_text_file(path: &Path) -> bool {
  path
    .extension()
    .is_some_and(|extension| extension.eq_ignore_ascii_case("txt"))
    && fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Opens an existing text file with the system's editor. `false`: refused or not started.
#[must_use]
pub fn open_text_file(path: &Path) -> bool {
  if !is_text_file(path) {
    return false;
  }
  #[cfg(target_os = "windows")]
  let spawned = explorer(path).spawn();
  #[cfg(target_os = "macos")]
  let spawned = Command::new("open").arg("-t").arg(path).spawn();
  #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
  let spawned = Command::new("xdg-open").arg(path).spawn();
  spawned.is_ok()
}

pub fn is_allowed_external_url(u: &str) -> bool {
  let lower = u.trim().to_ascii_lowercase();
  lower.starts_with("https://accounts.spotify.com/")
    || lower.starts_with("https://last.fm/")
    || lower.starts_with("https://www.last.fm/")
    || lower.starts_with("https://github.com/")
    || lower.starts_with("https://ko-fi.com/")
}

pub fn open_external_url(u: &str) {
  if !is_allowed_external_url(u) {
    return;
  }
  #[cfg(target_os = "windows")]
  {
    let _ = Command::new("rundll32")
      .args(["url.dll,FileProtocolHandler", u.trim()])
      .spawn();
  }
  #[cfg(target_os = "macos")]
  {
    let _ = Command::new("open").arg(u.trim()).spawn();
  }
  #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
  {
    let _ = Command::new("xdg-open").arg(u.trim()).spawn();
  }
}

/// Longest URL handed to the default browser.
const MAX_BROWSER_URL: usize = 2048;
/// Shortest delay between two openings by [`open_https_in_browser`].
const BROWSER_OPEN_INTERVAL: Duration = Duration::from_secs(2);

/// URL to hand to the default browser: `https`, ASCII domain name (no `xn--` label), default port, no
/// credentials, at most 2 048 bytes. Returns the normalized form (percent-encoded), never the raw input.
#[must_use]
pub fn openable_https(u: &str) -> Option<String> {
  if u.len() > MAX_BROWSER_URL {
    return None;
  }
  let url = url::Url::parse(u.trim()).ok()?;
  // `url` turns an IDN into punycode: an `xn--` label is refused as well (look-alike hosts).
  let ascii_domain = matches!(url.host(), Some(url::Host::Domain(host))
    if host.is_ascii() && !host.split('.').any(|label| label.starts_with("xn--")));
  let plain = url.scheme() == "https"
    && ascii_domain
    && url.port().is_none()
    && url.username().is_empty()
    && url.password().is_none();
  (plain && url.as_str().len() <= MAX_BROWSER_URL).then(|| url.into())
}

/// Opens any `https` page accepted by [`openable_https`] in the default browser, at most once every 2 s
/// (a page cannot flood the desktop with tabs). Unlike [`open_external_url`], no fixed list: the sign-in window
/// sends here the pages it refuses to show. `true` if the browser was asked to open it.
pub fn open_https_in_browser(u: &str) -> bool {
  static LAST: Mutex<Option<Instant>> = Mutex::new(None);
  let Some(url) = openable_https(u) else {
    return false;
  };
  let Ok(mut last) = LAST.lock() else {
    return false;
  };
  let now = Instant::now();
  if last.is_some_and(|at| now.saturating_duration_since(at) < BROWSER_OPEN_INTERVAL) {
    return false;
  }
  *last = Some(now);
  drop(last);
  #[cfg(target_os = "windows")]
  {
    let _ = Command::new("rundll32")
      .args(["url.dll,FileProtocolHandler", &url])
      .spawn();
  }
  #[cfg(target_os = "macos")]
  {
    let _ = Command::new("open").arg(&url).spawn();
  }
  #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
  {
    let _ = Command::new("xdg-open").arg(&url).spawn();
  }
  true
}

#[cfg(test)]
mod tests {
  use super::{is_allowed_external_url, openable_https};

  #[test]
  fn google_sign_in_pages_are_not_external_urls_any_more() {
    assert!(!is_allowed_external_url(
      "https://accounts.google.com/o/oauth2/v2/auth?client_id=x"
    ));
    assert!(is_allowed_external_url(
      "https://accounts.spotify.com/authorize"
    ));
    assert!(is_allowed_external_url("https://ko-fi.com/pouskit"));
    assert!(!is_allowed_external_url(
      "https://ko-fi.com.example/pouskit"
    ));
  }

  #[test]
  fn only_plain_https_pages_go_to_the_browser() {
    assert_eq!(
      openable_https(" https://Support.Google.com/accounts?p=x y ").as_deref(),
      Some("https://support.google.com/accounts?p=x%20y")
    );
    for refused in [
      "http://support.google.com/",
      "https://user:pw@support.google.com/",
      "https://user@support.google.com/",
      "https://support.google.com:8443/",
      "https://127.0.0.1/",
      "https://[::1]/",
      "https://bücher.example/",
      "https://xn--bcher-kva.example/",
      "file:///C:/Windows/notepad.exe",
      "javascript:alert(1)",
      "ms-settings:privacy",
      "not a url",
    ] {
      assert_eq!(openable_https(refused), None, "{refused}");
    }
    let long = format!("https://support.google.com/{}", "a".repeat(2048));
    assert_eq!(openable_https(&long), None);
  }
}

#[cfg(test)]
mod text_file_tests {
  use super::*;

  #[test]
  fn the_verbatim_prefix_is_removed_before_a_drive_letter_only() {
    for (path, expected) in [
      (r"\\?\C:\Users\a\crash.txt", r"C:\Users\a\crash.txt"),
      (r"\\?\d:\x.txt", r"d:\x.txt"),
      (r"\\?\UNC\server\share\x.txt", r"\\?\UNC\server\share\x.txt"),
      (r"\\?\Volume{0}\x.txt", r"\\?\Volume{0}\x.txt"),
      (r"C:\x.txt", r"C:\x.txt"),
      (r"\\?\", r"\\?\"),
    ] {
      assert_eq!(
        without_verbatim_prefix(Path::new(path)),
        Path::new(expected),
        "{path}"
      );
    }
  }

  #[cfg(windows)]
  #[test]
  fn explorer_gets_one_quoted_path_with_backslashes() {
    for (path, expected) in [
      (r"D:\Rock,Pop", r#""D:\Rock,Pop""#),
      (r"D:\Live, 2024", r#""D:\Live, 2024""#),
      ("D:/Music/Riff", r#""D:\Music\Riff""#),
      (r"\\?\C:\Users\a\bin", r#""C:\Users\a\bin""#),
      (r"\\nas\music", r#""\\nas\music""#),
      (r"D:\", r#""D:\""#),
    ] {
      let command = explorer(Path::new(path));
      assert!(command.get_args().eq([expected]), "{command:?}");
    }
  }

  #[test]
  fn only_an_existing_text_file_is_opened() {
    let dir = crate::test_temp::TempDir::new("open-text");
    let text = dir.join("report.txt");
    fs::write(&text, b"x").unwrap();
    fs::write(dir.join("tool.exe"), b"x").unwrap();
    fs::create_dir(dir.join("folder.txt")).unwrap();
    assert!(is_text_file(&text));
    for refused in ["tool.exe", "folder.txt", "missing.txt"] {
      assert!(!is_text_file(&dir.join(refused)), "{refused}");
      assert!(!open_text_file(&dir.join(refused)), "{refused}");
    }
  }
}
