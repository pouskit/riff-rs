//! Dominant colour of a cover.

use image::imageops::FilterType;
use material_colors::color::Rgb;
use material_colors::image::extract_color;

const SAMPLE_SIZE: u32 = 128;

/// Source colour extracted from a PNG or JPEG image. Long computation: run off the UI thread.
///
/// # Errors
/// Image illisible.
pub fn source_from_image(bytes: &[u8]) -> Result<Rgb, image::ImageError> {
  let small = crate::images::read_image(bytes)?
    .resize(SAMPLE_SIZE, SAMPLE_SIZE, FilterType::Triangle)
    .into_rgb8();
  let pixels: Vec<Rgb> = small.pixels().map(|p| Rgb::new(p[0], p[1], p[2])).collect();
  Ok(extract_color(&pixels))
}

/// Source colour of decoded RGBA pixels of rows of `width`, on a grid of 64 by 64 at most.
#[must_use]
pub fn source_from_rgba(rgba: &[u8], width: u32) -> Rgb {
  let stride = width as usize * 4;
  let rows = rgba.len().checked_div(stride).unwrap_or(0);
  if rows == 0 {
    return crate::theme::scheme::DEFAULT_SOURCE;
  }
  let (across, down) = ((width as usize).div_ceil(64), rows.div_ceil(64));
  let pixels: Vec<Rgb> = rgba
    .chunks_exact(stride)
    .step_by(down)
    .flat_map(|row| row.as_chunks::<4>().0.iter().step_by(across))
    .map(|p| Rgb::new(p[0], p[1], p[2]))
    .collect();
  extract_color(&pixels)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::theme::{contrast, scheme};
  use std::path::Path;

  /// A tiny file may announce a huge image.
  #[test]
  fn an_oversized_image_is_refused() {
    let png = |width: u32| {
      let mut bytes = std::io::Cursor::new(Vec::new());
      image::RgbImage::new(width, 1)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
      bytes.into_inner()
    };
    assert!(source_from_image(&png(4096)).is_ok());
    assert!(source_from_image(&png(4097)).is_err());
  }

  fn cover(index: u32) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/data/cover{index}.png"));
    std::fs::read(path).expect("cover")
  }

  #[test]
  fn three_covers_give_readable_schemes_in_both_modes() {
    for index in 1..=3 {
      let source = source_from_image(&cover(index)).expect("image");
      for dark in [true, false] {
        let schema = scheme::from_source(source, dark);
        for (pair, foreground, background) in contrast::pairs(&schema) {
          let ratio = contrast::ratio(foreground, background);
          assert!(
            ratio >= contrast::REQUIRED_RATIO,
            "cover {index} dark={dark} {pair} {ratio:.2}"
          );
        }
      }
    }
  }

  #[test]
  fn different_covers_give_different_sources() {
    let sources: Vec<Rgb> = (1..=3)
      .map(|index| source_from_image(&cover(index)).expect("image"))
      .collect();
    assert_ne!(sources[0], sources[1]);
    assert_ne!(sources[1], sources[2]);
  }

  #[test]
  fn invalid_bytes_give_an_error() {
    assert!(source_from_image(b"not an image").is_err());
  }
}
