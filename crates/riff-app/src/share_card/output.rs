//! Where the image of a card goes: the clipboard or a PNG file.

use crate::library::safe_file_name;
use image::RgbaImage;
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

const RETRY_DELAY: Duration = Duration::from_millis(100);
/// Leaves room under the 255 bytes of a file name for the extension and the temporary suffix of an atomic write.
const MAX_NAME_BYTES: usize = 150;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClipboardError {
  /// Held by another program.
  #[error("the clipboard is busy")]
  Busy,
  #[error("{0}")]
  Failed(String),
}

impl ClipboardError {
  /// Translation key of the message shown to the user.
  #[must_use]
  pub const fn message(&self) -> &'static str {
    match self {
      Self::Busy => "Could not copy the image: the clipboard is busy",
      Self::Failed(_) => "Could not copy the image",
    }
  }
}

/// The clipboard, behind a small interface so that tests never touch the real one.
pub trait ImageClipboard {
  /// # Errors
  /// Busy or unusable clipboard.
  fn set_image(&mut self, image: &RgbaImage) -> Result<(), ClipboardError>;
}

/// Puts `image` in the clipboard; a busy one is tried once more. Blocking: run it off the UI thread.
///
/// # Errors
/// As [`ImageClipboard::set_image`].
pub fn copy(clipboard: &mut impl ImageClipboard, image: &RgbaImage) -> Result<(), ClipboardError> {
  match clipboard.set_image(image) {
    Err(ClipboardError::Busy) => {
      std::thread::sleep(RETRY_DELAY);
      clipboard.set_image(image)
    }
    done => done,
  }
}

/// On Linux the program that copied serves the content: the handle stays alive as long as the app.
static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

pub struct SystemClipboard;

impl ImageClipboard for SystemClipboard {
  fn set_image(&mut self, image: &RgbaImage) -> Result<(), ClipboardError> {
    let failed = |err: arboard::Error| match err {
      arboard::Error::ClipboardOccupied => ClipboardError::Busy,
      err => ClipboardError::Failed(err.to_string()),
    };
    let mut held = CLIPBOARD.lock().unwrap_or_else(PoisonError::into_inner);
    let mut clipboard = match held.take() {
      Some(clipboard) => clipboard,
      None => arboard::Clipboard::new().map_err(failed)?,
    };
    let done = clipboard.set_image(arboard::ImageData {
      width: image.width() as usize,
      height: image.height() as usize,
      bytes: Cow::Borrowed(image.as_raw()),
    });
    *held = Some(clipboard);
    done.map_err(failed)
  }
}

/// "Artist - Title.png", a valid file name on every system.
#[must_use]
pub fn file_name(artist: &str, title: &str) -> String {
  let parts: Vec<&str> = [artist, title]
    .into_iter()
    .map(str::trim)
    .filter(|part| !part.is_empty())
    .collect();
  let safe: String = safe_file_name(&parts.join(" - "))
    .chars()
    .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    .map(|c| if c.is_control() { ' ' } else { c })
    .collect();
  let trimmed = |name: &str| name.trim_matches(|c| c == '.' || c == ' ').to_string();
  let mut name = trimmed(&safe);
  if name.len() > MAX_NAME_BYTES {
    name.truncate(name.floor_char_boundary(MAX_NAME_BYTES));
    name = trimmed(&name);
  }
  if name.is_empty() {
    name = "Riff".to_string();
  }
  // Device names of Windows, with or without an extension.
  let stem = name
    .split('.')
    .next()
    .unwrap_or_default()
    .to_ascii_uppercase();
  let numbered = |prefix: &str| {
    stem
      .strip_prefix(prefix)
      .is_some_and(|rest| matches!(rest.as_bytes(), [b'1'..=b'9']))
  };
  if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
    name.insert(0, '_');
  }
  name.push_str(".png");
  name
}

/// Writes `image` as a PNG at `path`, ".png" added if missing: either the old file or the new one is whole on disk.
///
/// # Errors
/// Encoding or writing failed.
pub fn save_png(path: PathBuf, image: &RgbaImage) -> Result<PathBuf, String> {
  let png = path
    .extension()
    .is_some_and(|extension| extension.eq_ignore_ascii_case("png"));
  let path = if png {
    path
  } else {
    let mut name = path.into_os_string();
    name.push(".png");
    PathBuf::from(name)
  };
  let mut bytes = std::io::Cursor::new(Vec::new());
  image
    .write_to(&mut bytes, image::ImageFormat::Png)
    .map_err(|err| err.to_string())?;
  riff_core::persist::write_atomic(&path, &bytes.into_inner()).map_err(|err| err.to_string())?;
  Ok(path)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::{TempDir, leftover_tmp};
  use image::{Rgba, RgbaImage};

  fn sample() -> RgbaImage {
    RgbaImage::from_fn(8, 4, |x, y| Rgba([x as u8 * 30, y as u8 * 60, 7, 255]))
  }

  /// Answers with the next outcome at each call.
  struct Fake {
    outcomes: Vec<Result<(), ClipboardError>>,
    calls: usize,
  }

  impl ImageClipboard for Fake {
    fn set_image(&mut self, image: &RgbaImage) -> Result<(), ClipboardError> {
      assert_eq!(image, &sample());
      self.calls += 1;
      self.outcomes.remove(0)
    }
  }

  fn copied(outcomes: Vec<Result<(), ClipboardError>>) -> (Result<(), ClipboardError>, usize) {
    let mut fake = Fake { outcomes, calls: 0 };
    let done = copy(&mut fake, &sample());
    (done, fake.calls)
  }

  #[test]
  fn a_busy_clipboard_is_tried_once_more() {
    let busy = || Err(ClipboardError::Busy);
    let broken = || Err(ClipboardError::Failed("no display".to_string()));
    assert_eq!(copied(vec![Ok(())]), (Ok(()), 1));
    assert_eq!(copied(vec![busy(), Ok(())]), (Ok(()), 2));
    assert_eq!(copied(vec![busy(), busy(), Ok(())]), (busy(), 2));
    assert_eq!(copied(vec![broken(), Ok(())]), (broken(), 1));
  }

  #[test]
  fn the_file_holds_the_same_pixels_and_ends_in_png() {
    let dir = TempDir::new("share");
    let written = save_png(dir.join("card"), &sample()).expect("saved");
    assert_eq!(written, dir.join("card.png"));
    assert_eq!(image::open(&written).expect("png").into_rgba8(), sample());
    // An existing file is replaced, and a typed extension is kept in the name.
    assert_eq!(save_png(written.clone(), &sample()), Ok(written));
    let other = save_png(dir.join("card.jpg"), &sample()).expect("saved");
    assert_eq!(other, dir.join("card.jpg.png"));
    let upper = save_png(dir.join("card.PNG"), &sample()).expect("saved");
    assert_eq!(upper, dir.join("card.PNG"));
    assert_eq!(leftover_tmp(&dir), 0);
  }

  #[test]
  fn an_unwritable_place_is_an_error_without_leftovers() {
    let dir = TempDir::new("share");
    std::fs::create_dir(dir.join("card.png")).expect("folder");
    assert!(save_png(dir.join("card.png"), &sample()).is_err());
    assert_eq!(leftover_tmp(&dir), 0);
  }

  #[test]
  fn a_hostile_name_stays_a_file_name() {
    assert_eq!(file_name("Artist", "Title"), "Artist - Title.png");
    assert_eq!(file_name("", "Title"), "Title.png");
    assert_eq!(file_name("", ""), "Riff.png");
    assert_eq!(file_name("..", ".."), "-.png");
    assert_eq!(file_name("", " ... "), "Riff.png");
    assert_eq!(file_name("", "CON"), "_CON.png");
    assert_eq!(file_name("", "com1.old"), "_com1.old.png");
    assert_eq!(file_name("a/b", "c\\d:e\nf"), "a_b - c_d_e f.png");
    let long = file_name(&"é".repeat(400), &"漢".repeat(400));
    assert!(long.len() <= MAX_NAME_BYTES + 4, "{}", long.len());
    for hostile in [
      "../../etc/passwd",
      "..\\..\\x",
      "a\0b",
      "<>|?*\"",
      "\u{202e}gnp.exe",
    ] {
      let name = file_name(hostile, hostile);
      assert_eq!(
        std::path::Path::new(&name).components().count(),
        1,
        "{name}"
      );
      assert!(!name.contains(char::is_control) && !name.contains('\u{202e}'));
      assert!(!name.starts_with('.'), "{name}");
    }
  }
}
