//! Ambient cover-art wallpaper renderer (1:1 port of `wallpaper-sync-mod`).

use super::config::{MonitorTile, RenderParams};
use image::ImageEncoder;
use image::codecs::jpeg::JpegEncoder;
use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

const NOISE_TILE_SIZE: usize = 512;
const NOISE_BASE_STDDEV: f64 = 64.0;
const MAX_DITHER_SIGMA: f64 = 24.0;

/// Packed RGB24 image buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbImage {
  pub width: u32,
  pub height: u32,
  pub data: Vec<u8>,
}

impl RgbImage {
  #[must_use]
  pub fn new(width: u32, height: u32) -> Self {
    let w = width.max(1);
    let h = height.max(1);
    Self {
      width: w,
      height: h,
      data: vec![0; w as usize * h as usize * 3],
    }
  }

  #[must_use]
  pub fn filled(width: u32, height: u32, rgb: [u8; 3]) -> Self {
    let mut img = Self::new(width, height);
    img.fill(rgb);
    img
  }

  pub fn fill(&mut self, rgb: [u8; 3]) {
    for px in self.data.as_chunks_mut::<3>().0 {
      *px = rgb;
    }
  }
}

#[inline]
fn clamp_u8(v: f64) -> u8 {
  if v <= 0.0 {
    0
  } else if v >= 255.0 {
    255
  } else {
    v.round() as u8
  }
}

/// Decodes raw image bytes (PNG/JPEG/WebP) into an RGB24 buffer.
///
/// # Errors
/// Returns an error when the bytes cannot be decoded, exceed the limits of
/// `images::decode` (4096 px, 64 MiB) or dimensions are zero.
pub fn decode_rgb(bytes: &[u8]) -> Result<RgbImage, image::ImageError> {
  let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
  let mut limits = image::Limits::default();
  limits.max_image_width = Some(4096);
  limits.max_image_height = Some(4096);
  limits.max_alloc = Some(64 * 1024 * 1024);
  reader.limits(limits);
  let decoded = reader.decode()?.into_rgb8();
  let (width, height) = (decoded.width(), decoded.height());
  if width == 0 || height == 0 {
    return Err(image::ImageError::Limits(
      image::error::LimitError::from_kind(image::error::LimitErrorKind::DimensionError),
    ));
  }
  Ok(RgbImage {
    width,
    height,
    data: decoded.into_raw(),
  })
}

/// Converts a pre-decoded RGBA8 buffer into an [`RgbImage`], compositing transparent pixels over black.
#[must_use]
pub fn rgba_to_rgb(width: u32, height: u32, rgba: &[u8]) -> Option<RgbImage> {
  if width == 0 || height == 0 {
    return None;
  }
  let pixel_count = (width as usize).checked_mul(height as usize)?;
  let expected_bytes = pixel_count.checked_mul(4)?;
  if rgba.len() != expected_bytes {
    return None;
  }
  let mut data = vec![0u8; pixel_count * 3];
  for (src, dst) in rgba
    .as_chunks::<4>()
    .0
    .iter()
    .zip(data.as_chunks_mut::<3>().0.iter_mut())
  {
    let a = src[3];
    if a == 255 {
      dst[0] = src[0];
      dst[1] = src[1];
      dst[2] = src[2];
    } else if a > 0 {
      let a = u16::from(a);
      dst[0] = ((u16::from(src[0]) * a) / 255) as u8;
      dst[1] = ((u16::from(src[1]) * a) / 255) as u8;
      dst[2] = ((u16::from(src[2]) * a) / 255) as u8;
    }
  }
  Some(RgbImage {
    width,
    height,
    data,
  })
}

/// Encodes an [`RgbImage`] as JPEG at quality 95 for the disk cache.
///
/// # Errors
/// Returns an error if the JPEG encoder fails.
pub fn encode_jpeg_95(img: &RgbImage) -> Result<Vec<u8>, image::ImageError> {
  let mut out = Vec::new();
  let encoder = JpegEncoder::new_with_quality(&mut out, 95);
  encoder.write_image(
    &img.data,
    img.width,
    img.height,
    image::ExtendedColorType::Rgb8,
  )?;
  Ok(out)
}

/// Encodes an [`RgbImage`] as an uncompressed 24-bit bottom-up Windows BMP.
#[must_use]
pub fn encode_bmp_24(img: &RgbImage) -> Vec<u8> {
  let row_bytes = img.width as usize * 3;
  let padded_row = row_bytes + (4 - (row_bytes % 4)) % 4;
  let pixel_bytes = padded_row * img.height as usize;
  let file_size = 54 + pixel_bytes;
  let mut buf = vec![0u8; file_size];

  buf[0..2].copy_from_slice(b"BM");
  buf[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
  buf[10..14].copy_from_slice(&54u32.to_le_bytes());
  buf[14..18].copy_from_slice(&40u32.to_le_bytes());
  buf[18..22].copy_from_slice(&(img.width as i32).to_le_bytes());
  buf[22..26].copy_from_slice(&(img.height as i32).to_le_bytes());
  buf[26..28].copy_from_slice(&1u16.to_le_bytes());
  buf[28..30].copy_from_slice(&24u16.to_le_bytes());
  buf[34..38].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());
  buf[38..42].copy_from_slice(&2835i32.to_le_bytes());
  buf[42..46].copy_from_slice(&2835i32.to_le_bytes());

  let h = img.height as usize;
  for r in 0..h {
    let src_off = (h - 1 - r) * row_bytes;
    let dst_off = 54 + r * padded_row;
    let src_row = &img.data[src_off..src_off + row_bytes];
    let dst_row = &mut buf[dst_off..dst_off + row_bytes];
    for (s, d) in src_row
      .as_chunks::<3>()
      .0
      .iter()
      .zip(dst_row.as_chunks_mut::<3>().0)
    {
      d[0] = s[2];
      d[1] = s[1];
      d[2] = s[0];
    }
  }
  buf
}

/// Root-mean-square average RGB color of an image (`ie`).
#[must_use]
pub fn rms_average_color(img: &RgbImage) -> [u8; 3] {
  let count = (img.data.len() / 3).max(1) as f64;
  let (mut r, mut g, mut b) = (0f64, 0f64, 0f64);
  for px in img.data.as_chunks::<3>().0 {
    let pr = f64::from(px[0]);
    let pg = f64::from(px[1]);
    let pb = f64::from(px[2]);
    r += pr * pr;
    g += pg * pg;
    b += pb * pb;
  }
  [
    (r / count).sqrt().round() as u8,
    (g / count).sqrt().round() as u8,
    (b / count).sqrt().round() as u8,
  ]
}

/// Chroma-weighted RMS average RGB color favoring saturated accents while staying neutral on B&W covers.
#[must_use]
pub fn vibrant_average_color(img: &RgbImage) -> [u8; 3] {
  const BASE_WEIGHT: f64 = 0.05;
  const CHROMA_BOOST: f64 = 12.0;

  let (mut r_acc, mut g_acc, mut b_acc, mut w_sum) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
  for px in img.data.as_chunks::<3>().0 {
    let r = f64::from(px[0]);
    let g = f64::from(px[1]);
    let b = f64::from(px[2]);
    let chroma = (r.max(g).max(b) - r.min(g).min(b)) / 255.0;
    let w = BASE_WEIGHT + CHROMA_BOOST * chroma * chroma;
    r_acc += w * r * r;
    g_acc += w * g * g;
    b_acc += w * b * b;
    w_sum += w;
  }
  if w_sum <= 0.0 {
    return [0, 0, 0];
  }
  [
    clamp_u8((r_acc / w_sum).sqrt()),
    clamp_u8((g_acc / w_sum).sqrt()),
    clamp_u8((b_acc / w_sum).sqrt()),
  ]
}

/// Soft-knee luminance cap preserving shadows and hue ratios while taming overly bright/white covers.
pub fn cap_luminance_soft_knee(img: &mut RgbImage, cap: f64) {
  if cap >= 1.0 {
    return;
  }
  let cap = cap.clamp(0.05, 1.0) as f32;
  let knee = cap * 0.75;
  let headroom = (cap - knee).max(1e-6);

  for px in img.data.as_chunks_mut::<3>().0 {
    let rf = f32::from(px[0]);
    let gf = f32::from(px[1]);
    let bf = f32::from(px[2]);
    let lum = (0.299 * rf + 0.587 * gf + 0.114 * bf) * (1.0 / 255.0);
    if lum > knee {
      let excess = lum - knee;
      let target = knee + headroom * (excess / (excess + headroom));
      let scale = target / lum;
      px[0] = clamp_u8_f32(rf * scale);
      px[1] = clamp_u8_f32(gf * scale);
      px[2] = clamp_u8_f32(bf * scale);
    }
  }
}

#[inline]
fn perceived_luminance(rgb: [f64; 3]) -> f64 {
  (0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]) / 255.0
}

/// Iteratively darkens `rgb` by `step` until perceived luminance drops below `cap` (`oe`).
#[must_use]
pub fn darken_color(rgb: [u8; 3], cap: f64, step: f64) -> [u8; 3] {
  let step = step.clamp(0.1, 0.99);
  let mut r = f64::from(rgb[0]);
  let mut g = f64::from(rgb[1]);
  let mut b = f64::from(rgb[2]);
  while perceived_luminance([r, g, b]) >= cap {
    r *= step;
    g *= step;
    b *= step;
    if r.max(g).max(b) < 1.0 {
      break;
    }
  }
  [r.round() as u8, g.round() as u8, b.round() as u8]
}

#[must_use]
pub fn album_base_color(cover: &RgbImage, params: &RenderParams) -> [u8; 3] {
  darken_color(
    vibrant_average_color(cover),
    f64::from(params.luminosity_cap),
    f64::from(params.darken_step),
  )
}

#[must_use]
pub fn canvas_bg_color(cover: &RgbImage, params: &RenderParams) -> [u8; 3] {
  let base = album_base_color(cover, params);
  let b = f64::from(params.brightness);
  [
    clamp_u8(f64::from(base[0]) * b),
    clamp_u8(f64::from(base[1]) * b),
    clamp_u8(f64::from(base[2]) * b),
  ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
  Bilinear,
  Bicubic,
  Lanczos,
}

impl Filter {
  const fn support(self) -> f64 {
    match self {
      Self::Bilinear => 1.0,
      Self::Bicubic => 2.0,
      Self::Lanczos => 3.0,
    }
  }

  fn eval(self, x: f64) -> f64 {
    let ax = x.abs();
    match self {
      Self::Bilinear => {
        if ax < 1.0 {
          1.0 - ax
        } else {
          0.0
        }
      }
      Self::Bicubic => {
        let a = -0.5;
        if ax < 1.0 {
          (1.5 * ax - 2.5) * ax * ax + 1.0
        } else if ax < 2.0 {
          ((ax - 5.0) * ax + 8.0) * ax * a - 4.0 * a
        } else {
          0.0
        }
      }
      Self::Lanczos => {
        if ax < 3.0 {
          sinc(ax) * sinc(ax / 3.0)
        } else {
          0.0
        }
      }
    }
  }
}

#[inline]
fn sinc(x: f64) -> f64 {
  if x == 0.0 {
    1.0
  } else {
    let px = PI * x;
    px.sin() / px
  }
}

struct KernelTable {
  ksize: usize,
  bounds: Vec<usize>,
  weights: Vec<f64>,
}

fn build_kernels(src_len: u32, dst_len: u32, filter: Filter) -> KernelTable {
  let src_f = f64::from(src_len);
  let dst_usize = dst_len as usize;
  let ratio = src_f / f64::from(dst_len);
  let scale = ratio.max(1.0);
  let support = filter.support() * scale;
  let ksize = (support.ceil() as usize) * 2 + 1;
  let inv_scale = 1.0 / scale;

  let mut bounds = vec![0usize; dst_usize * 2];
  let mut weights = vec![0.0f64; dst_usize * ksize];

  for i in 0..dst_usize {
    let center = (i as f64 + 0.5) * ratio;
    let start = (center - support + 0.5).trunc().max(0.0) as usize;
    let end = ((center + support + 0.5).trunc() as usize).min(src_len as usize);
    let count = end.saturating_sub(start);
    let base = i * ksize;
    let mut sum = 0.0;
    for k in 0..count {
      let w = filter.eval(((start + k) as f64 - center + 0.5) * inv_scale);
      weights[base + k] = w;
      sum += w;
    }
    if sum != 0.0 {
      for k in 0..count {
        weights[base + k] /= sum;
      }
    }
    bounds[i * 2] = start;
    bounds[i * 2 + 1] = count;
  }

  KernelTable {
    ksize,
    bounds,
    weights,
  }
}

#[inline]
fn clamp_u8_f32(v: f32) -> u8 {
  if v <= 0.0 {
    0
  } else if v >= 255.0 {
    255
  } else {
    v.round() as u8
  }
}

struct BilinearAxis {
  idx0: Vec<usize>,
  idx1: Vec<usize>,
  w0: Vec<f32>,
  w1: Vec<f32>,
}

fn build_bilinear_axis(src_len: u32, dst_len: u32, stride: usize) -> BilinearAxis {
  let src_f = src_len as f32;
  let ratio = src_f / dst_len as f32;
  let dst_usize = dst_len as usize;
  let max_src = (src_len - 1) as usize;
  let mut idx0 = Vec::with_capacity(dst_usize);
  let mut idx1 = Vec::with_capacity(dst_usize);
  let mut w0 = Vec::with_capacity(dst_usize);
  let mut w1 = Vec::with_capacity(dst_usize);

  for i in 0..dst_usize {
    let pos = (i as f32 + 0.5) * ratio - 0.5;
    if pos <= 0.0 {
      idx0.push(0);
      idx1.push(0);
      w0.push(1.0);
      w1.push(0.0);
    } else if pos >= max_src as f32 {
      let last = max_src * stride;
      idx0.push(last);
      idx1.push(last);
      w0.push(1.0);
      w1.push(0.0);
    } else {
      let i0 = pos.floor() as usize;
      let f = pos - i0 as f32;
      let i1 = (i0 + 1).min(max_src);
      idx0.push(i0 * stride);
      idx1.push(i1 * stride);
      w0.push(1.0 - f);
      w1.push(f);
    }
  }

  BilinearAxis { idx0, idx1, w0, w1 }
}

fn resize_bilinear(img: &RgbImage, dst_w: u32, dst_h: u32) -> RgbImage {
  if img.width == dst_w && img.height == dst_h {
    return img.clone();
  }

  let horiz_storage;
  let mid = if img.width == dst_w {
    img
  } else {
    let ax = build_bilinear_axis(img.width, dst_w, 3);
    let mut tmp = RgbImage::new(dst_w, img.height);
    let src_stride = img.width as usize * 3;
    let dst_stride = dst_w as usize * 3;
    for y in 0..img.height as usize {
      let s_row = &img.data[y * src_stride..(y + 1) * src_stride];
      let d_row = &mut tmp.data[y * dst_stride..(y + 1) * dst_stride];
      for x in 0..dst_w as usize {
        let i0 = ax.idx0[x];
        let i1 = ax.idx1[x];
        let w0 = ax.w0[x];
        let w1 = ax.w1[x];
        let d = x * 3;
        d_row[d] = clamp_u8_f32(f32::from(s_row[i0]) * w0 + f32::from(s_row[i1]) * w1);
        d_row[d + 1] = clamp_u8_f32(f32::from(s_row[i0 + 1]) * w0 + f32::from(s_row[i1 + 1]) * w1);
        d_row[d + 2] = clamp_u8_f32(f32::from(s_row[i0 + 2]) * w0 + f32::from(s_row[i1 + 2]) * w1);
      }
    }
    horiz_storage = tmp;
    &horiz_storage
  };

  if mid.height == dst_h {
    return mid.clone();
  }

  let stride = dst_w as usize * 3;
  let ay = build_bilinear_axis(mid.height, dst_h, stride);
  let mut out = RgbImage::new(dst_w, dst_h);
  for y in 0..dst_h as usize {
    let s0 = &mid.data[ay.idx0[y]..ay.idx0[y] + stride];
    let s1 = &mid.data[ay.idx1[y]..ay.idx1[y] + stride];
    let d_row = &mut out.data[y * stride..(y + 1) * stride];
    let w0 = ay.w0[y];
    let w1 = ay.w1[y];
    for ((&a, &b), dst) in s0.iter().zip(s1.iter()).zip(d_row.iter_mut()) {
      *dst = clamp_u8_f32(f32::from(a) * w0 + f32::from(b) * w1);
    }
  }
  out
}

/// Separable resampling matching `D()` in `wallpaper-sync-mod`.
#[must_use]
pub fn resize(img: &RgbImage, dst_w: u32, dst_h: u32, filter: Filter) -> RgbImage {
  let dst_w = dst_w.max(1);
  let dst_h = dst_h.max(1);
  if img.width == dst_w && img.height == dst_h {
    return img.clone();
  }
  if filter == Filter::Bilinear {
    return resize_bilinear(img, dst_w, dst_h);
  }

  let horiz = if img.width == dst_w {
    None
  } else {
    let table = build_kernels(img.width, dst_w, filter);
    let mut out = RgbImage::new(dst_w, img.height);
    let src_stride = img.width as usize * 3;
    let dst_stride = dst_w as usize * 3;
    for y in 0..img.height as usize {
      let s_row = y * src_stride;
      let d_row = y * dst_stride;
      for x in 0..dst_w as usize {
        let start = table.bounds[x * 2];
        let count = table.bounds[x * 2 + 1];
        let w_base = x * table.ksize;
        let (mut r, mut g, mut b) = (0.0, 0.0, 0.0);
        for k in 0..count {
          let w = table.weights[w_base + k];
          let idx = s_row + (start + k) * 3;
          r += w * f64::from(img.data[idx]);
          g += w * f64::from(img.data[idx + 1]);
          b += w * f64::from(img.data[idx + 2]);
        }
        let d_idx = d_row + x * 3;
        out.data[d_idx] = clamp_u8(r);
        out.data[d_idx + 1] = clamp_u8(g);
        out.data[d_idx + 2] = clamp_u8(b);
      }
    }
    Some(out)
  };

  let mid = horiz.as_ref().unwrap_or(img);
  if mid.height == dst_h {
    return horiz.unwrap_or_else(|| img.clone());
  }

  let table = build_kernels(mid.height, dst_h, filter);
  let mut out = RgbImage::new(dst_w, dst_h);
  let stride = dst_w as usize * 3;
  for y in 0..dst_h as usize {
    let start = table.bounds[y * 2];
    let count = table.bounds[y * 2 + 1];
    let w_base = y * table.ksize;
    let d_row = y * stride;
    for x in 0..dst_w as usize {
      let (mut r, mut g, mut b) = (0.0, 0.0, 0.0);
      for k in 0..count {
        let w = table.weights[w_base + k];
        let idx = (start + k) * stride + x * 3;
        r += w * f64::from(mid.data[idx]);
        g += w * f64::from(mid.data[idx + 1]);
        b += w * f64::from(mid.data[idx + 2]);
      }
      let d_idx = d_row + x * 3;
      out.data[d_idx] = clamp_u8(r);
      out.data[d_idx + 1] = clamp_u8(g);
      out.data[d_idx + 2] = clamp_u8(b);
    }
  }
  out
}

fn crop(img: &RgbImage, x: u32, y: u32, w: u32, h: u32) -> RgbImage {
  let x = x.min(img.width.saturating_sub(1));
  let y = y.min(img.height.saturating_sub(1));
  let w = w.min(img.width.saturating_sub(x)).max(1);
  let h = h.min(img.height.saturating_sub(y)).max(1);
  let mut out = RgbImage::new(w, h);
  let src_stride = img.width as usize * 3;
  let row_bytes = w as usize * 3;
  for row in 0..h as usize {
    let src_off = (y as usize + row) * src_stride + x as usize * 3;
    let dst_off = row * row_bytes;
    out.data[dst_off..dst_off + row_bytes].copy_from_slice(&img.data[src_off..src_off + row_bytes]);
  }
  out
}

fn paste(dst: &mut RgbImage, src: &RgbImage, x: i32, y: i32) {
  let x0 = x.max(0) as u32;
  let y0 = y.max(0) as u32;
  if x0 >= dst.width || y0 >= dst.height {
    return;
  }
  let src_x0 = (-x).max(0) as u32;
  let src_y0 = (-y).max(0) as u32;
  if src_x0 >= src.width || src_y0 >= src.height {
    return;
  }
  let copy_w = (src.width - src_x0).min(dst.width - x0) as usize;
  let copy_h = (src.height - src_y0).min(dst.height - y0) as usize;
  let row_bytes = copy_w * 3;
  let src_stride = src.width as usize * 3;
  let dst_stride = dst.width as usize * 3;
  for row in 0..copy_h {
    let s_off = (src_y0 as usize + row) * src_stride + src_x0 as usize * 3;
    let d_off = (y0 as usize + row) * dst_stride + x0 as usize * 3;
    dst.data[d_off..d_off + row_bytes].copy_from_slice(&src.data[s_off..s_off + row_bytes]);
  }
}

/// Crops and scales `cover` to completely fill `(dst_w, dst_h)` while preserving aspect ratio.
#[must_use]
pub fn cover_fit_rgb(cover: &RgbImage, dst_w: u32, dst_h: u32) -> RgbImage {
  cover_fit(cover, dst_w.max(1), dst_h.max(1))
}

fn cover_fit(img: &RgbImage, dst_w: u32, dst_h: u32) -> RgbImage {
  let src_ratio = f64::from(img.width) / f64::from(img.height);
  let dst_ratio = f64::from(dst_w) / f64::from(dst_h);
  let (scaled_w, scaled_h) = if src_ratio > dst_ratio {
    (
      ((f64::from(dst_h) * src_ratio).round() as u32).max(1),
      dst_h,
    )
  } else {
    (
      dst_w,
      ((f64::from(dst_w) / src_ratio).round() as u32).max(1),
    )
  };
  let scaled = resize(img, scaled_w, scaled_h, Filter::Lanczos);
  let cx = scaled_w.saturating_sub(dst_w) / 2;
  let cy = scaled_h.saturating_sub(dst_h) / 2;
  crop(&scaled, cx, cy, dst_w, dst_h)
}

fn box_blur_pass_into(img: &RgbImage, out: &mut RgbImage, radius: f64, vertical: bool) {
  let r_int = radius.trunc() as isize;
  let inv = (1.0 / (radius * 2.0 + 1.0)) as f32;
  let edge_weight = ((1.0 - ((r_int * 2 + 1) as f64) / (radius * 2.0 + 1.0)) / 2.0) as f32;

  let (outer_len, inner_len, step, stride) = if vertical {
    (
      img.width as usize,
      img.height as isize,
      img.width as usize * 3,
      3usize,
    )
  } else {
    (
      img.height as usize,
      img.width as isize,
      3usize,
      img.width as usize * 3,
    )
  };
  let max_idx = inner_len - 1;
  let interior_start = r_int + 1;
  let interior_end = max_idx - r_int - 1;

  for outer in 0..outer_len {
    let base = outer * stride;
    for ch in 0..3 {
      let sample = |idx: isize| -> f32 {
        let clamped = idx.clamp(0, max_idx) as usize;
        f32::from(img.data[base + clamped * step + ch])
      };
      let mut acc = 0.0f32;
      for k in -r_int..=r_int {
        acc += sample(k);
      }

      if interior_start <= interior_end {
        for i in 0..interior_start {
          let val = acc * inv + (sample(i - r_int - 1) + sample(i + r_int + 1)) * edge_weight;
          out.data[base + (i as usize) * step + ch] = clamp_u8_f32(val);
          acc += sample(i + r_int + 1) - sample(i - r_int);
        }
        let left_off = (-r_int - 1) * (step as isize);
        let right_off = (r_int + 1) * (step as isize);
        let drop_off = (-r_int) * (step as isize);
        for i in interior_start..=interior_end {
          let center = (base + (i as usize) * step + ch) as isize;
          let left_edge = f32::from(img.data[(center + left_off) as usize]);
          let right_edge = f32::from(img.data[(center + right_off) as usize]);
          let val = acc * inv + (left_edge + right_edge) * edge_weight;
          out.data[center as usize] = clamp_u8_f32(val);
          acc += right_edge - f32::from(img.data[(center + drop_off) as usize]);
        }
        for i in (interior_end + 1)..=max_idx {
          let val = acc * inv + (sample(i - r_int - 1) + sample(i + r_int + 1)) * edge_weight;
          out.data[base + (i as usize) * step + ch] = clamp_u8_f32(val);
          acc += sample(i + r_int + 1) - sample(i - r_int);
        }
      } else {
        for i in 0..=max_idx {
          let val = acc * inv + (sample(i - r_int - 1) + sample(i + r_int + 1)) * edge_weight;
          out.data[base + (i as usize) * step + ch] = clamp_u8_f32(val);
          acc += sample(i + r_int + 1) - sample(i - r_int);
        }
      }
    }
  }
}

/// Three-pass fractional box blur approximating a Gaussian blur of standard deviation `sigma` (`pe`).
#[must_use]
pub fn gaussian_blur(img: &RgbImage, sigma: f64) -> RgbImage {
  if sigma <= 0.0 {
    return img.clone();
  }
  let n = sigma * sigma / 3.0;
  let rf = (((12.0 * n + 1.0).sqrt() - 1.0) / 2.0).floor();
  let radius =
    rf + (2.0 * rf + 1.0) * (rf * (rf + 1.0) - 3.0 * n) / (6.0 * (n - (rf + 1.0).powi(2)));
  let mut buf_a = img.clone();
  let mut buf_b = RgbImage::new(img.width, img.height);
  for _ in 0..3 {
    box_blur_pass_into(&buf_a, &mut buf_b, radius, false);
    std::mem::swap(&mut buf_a, &mut buf_b);
  }
  for _ in 0..3 {
    box_blur_pass_into(&buf_a, &mut buf_b, radius, true);
    std::mem::swap(&mut buf_a, &mut buf_b);
  }
  buf_a
}

fn flip_h(img: &RgbImage) -> RgbImage {
  let mut out = RgbImage::new(img.width, img.height);
  let w = img.width as usize;
  for y in 0..img.height as usize {
    for x in 0..w {
      let src = (y * w + (w - 1 - x)) * 3;
      let dst = (y * w + x) * 3;
      out.data[dst..dst + 3].copy_from_slice(&img.data[src..src + 3]);
    }
  }
  out
}

fn flip_v(img: &RgbImage) -> RgbImage {
  let mut out = RgbImage::new(img.width, img.height);
  let row_bytes = img.width as usize * 3;
  let h = img.height as usize;
  for y in 0..h {
    let src = (h - 1 - y) * row_bytes;
    let dst = y * row_bytes;
    out.data[dst..dst + row_bytes].copy_from_slice(&img.data[src..src + row_bytes]);
  }
  out
}

fn noise_tiles() -> &'static [RgbImage; 4] {
  static TILES: OnceLock<[RgbImage; 4]> = OnceLock::new();
  TILES.get_or_init(|| {
    let mut s = [24301u32, 608135816, 3084996962, 2654435769];
    let mut next_u01 = || -> f64 {
      let t = s[0] ^ (s[0] << 11);
      s[0] = s[1];
      s[1] = s[2];
      s[2] = s[3];
      s[3] = s[3] ^ (s[3] >> 19) ^ (t ^ (t >> 8));
      f64::from(s[3]) / 4_294_967_296.0
    };
    let mut base = RgbImage::new(NOISE_TILE_SIZE as u32, NOISE_TILE_SIZE as u32);
    for b in &mut base.data {
      let u1 = next_u01().max(1e-12);
      let u2 = next_u01();
      let z = (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos();
      *b = clamp_u8(128.0 + z * NOISE_BASE_STDDEV);
    }
    let h = flip_h(&base);
    let v = flip_v(&base);
    let hv = flip_v(&h);
    [base, h, v, hv]
  })
}

/// Applies deterministic tiled Gaussian dithering to prevent 8-bit gradient banding (`xe`).
pub fn apply_dither(img: &mut RgbImage, sigma: f64) {
  if sigma <= 0.0 {
    return;
  }
  let scale = (sigma.min(MAX_DITHER_SIGMA) / NOISE_BASE_STDDEV).min(1.0);
  let mut delta_lut = [0i16; 256];
  for (v, slot) in delta_lut.iter_mut().enumerate() {
    let scaled = clamp_u8(128.0 + (v as f64 - 128.0) * scale);
    *slot = i16::from(scaled) - 128;
  }

  let tiles = noise_tiles();
  let w = img.width as usize;
  let h = img.height as usize;

  let mut ty = 0usize;
  let mut y = 0usize;
  while y < h {
    let bh = NOISE_TILE_SIZE.min(h - y);
    let mut tx = 0usize;
    let mut x = 0usize;
    while x < w {
      let bw = NOISE_TILE_SIZE.min(w - x);
      let tile = &tiles[(ty * 3 + tx) % 4];
      for row in 0..bh {
        let t_off = row * NOISE_TILE_SIZE * 3;
        let i_off = ((y + row) * w + x) * 3;
        let len = bw * 3;
        let dst = &mut img.data[i_off..i_off + len];
        let noise = &tile.data[t_off..t_off + len];
        for (px, &n) in dst.iter_mut().zip(noise.iter()) {
          let sum = i16::from(*px) + delta_lut[n as usize];
          *px = sum.clamp(0, 255) as u8;
        }
      }
      x += NOISE_TILE_SIZE;
      tx += 1;
    }
    y += NOISE_TILE_SIZE;
    ty += 1;
  }
}

/// Applies album-color mix and global brightness using a 3x256 LUT (`we`).
pub fn apply_color_mix_and_brightness(
  img: &mut RgbImage,
  bg: [u8; 3],
  color_mix_ratio: u8,
  brightness: f64,
) {
  let mix = (f64::from(color_mix_ratio) / 100.0).clamp(0.0, 1.0);
  if mix == 0.0 && (brightness - 1.0).abs() < f64::EPSILON {
    return;
  }
  let keep = (1.0 - mix) * brightness;
  let mut lut = [0u8; 768];
  for c in 0..3 {
    let add = f64::from(bg[c]) * mix * brightness;
    for v in 0..256 {
      lut[c * 256 + v] = clamp_u8(v as f64 * keep + add);
    }
  }
  for px in img.data.as_chunks_mut::<3>().0 {
    px[0] = lut[px[0] as usize];
    px[1] = lut[256 + px[1] as usize];
    px[2] = lut[512 + px[2] as usize];
  }
}

fn apply_glow_opacity(img: &mut RgbImage, bg: [u8; 3], glow_opacity: f32) {
  if glow_opacity < 1.0 {
    let op = f64::from(glow_opacity);
    for px in img.data.as_chunks_mut::<3>().0 {
      for c in 0..3 {
        let base = f64::from(bg[c]);
        px[c] = clamp_u8(base + (f64::from(px[c]) - base) * op);
      }
    }
  }
}

fn render_single_core(
  cover: &RgbImage,
  width: u32,
  height: u32,
  params: &RenderParams,
) -> (RgbImage, Filter) {
  let width = width.max(1);
  let height = height.max(1);
  let scale = width
    .min(height)
    .checked_div(params.gradient_height)
    .map_or(1, |s| s.max(1));
  let gw = ((f64::from(width) / f64::from(scale)).round() as u32).max(1);
  let gh = ((f64::from(height) / f64::from(scale)).round() as u32).max(1);

  let glow_w =
    ((f64::from(gw) * f64::from(params.glow_size_percent) / 100.0).trunc() as u32).max(1);
  let glow_h =
    ((f64::from(gh) * f64::from(params.glow_size_percent) / 100.0).trunc() as u32).max(1);

  let qw = params.quality_px.min(glow_w).max(1);
  let qh = ((f64::from(qw) * f64::from(glow_h) / f64::from(glow_w)).round() as u32).max(1);
  let glow_seed = cover_fit(cover, qw, qh);

  // Extract dominant color from the compact cropped seed rather than the full cover (~200x faster).
  let bg = album_base_color(&glow_seed, params);

  let blur_sigma_full =
    f64::from(params.blur_px) * f64::from(gw) / f64::from(params.blur_ref_width.max(1));

  let (mut work, upscale_filter) = if blur_sigma_full > 4.0 && gw > 320 {
    let work_w = 320u32.max(qw).min(gw);
    let work_h = ((f64::from(gh) * f64::from(work_w) / f64::from(gw)).round() as u32)
      .max(qh)
      .max(1);
    let work_glow_w =
      ((f64::from(work_w) * f64::from(params.glow_size_percent) / 100.0).trunc() as u32).max(1);
    let work_glow_h =
      ((f64::from(work_h) * f64::from(params.glow_size_percent) / 100.0).trunc() as u32).max(1);

    let mut glow = resize(&glow_seed, work_glow_w, work_glow_h, Filter::Bilinear);
    apply_glow_opacity(&mut glow, bg, params.glow_opacity);

    let mut work_canvas = RgbImage::filled(work_w, work_h, bg);
    let ox = (work_w as i32 - work_glow_w as i32).div_euclid(2);
    let oy = (work_h as i32 - work_glow_h as i32).div_euclid(2);
    paste(&mut work_canvas, &glow, ox, oy);

    let work_sigma = blur_sigma_full * f64::from(work_w) / f64::from(gw);
    (gaussian_blur(&work_canvas, work_sigma), Filter::Bilinear)
  } else {
    let mut glow = resize(&glow_seed, glow_w, glow_h, Filter::Bilinear);
    apply_glow_opacity(&mut glow, bg, params.glow_opacity);

    let mut canvas = RgbImage::filled(gw, gh, bg);
    let ox = (gw as i32 - glow_w as i32).div_euclid(2);
    let oy = (gh as i32 - glow_h as i32).div_euclid(2);
    paste(&mut canvas, &glow, ox, oy);

    (gaussian_blur(&canvas, blur_sigma_full), Filter::Bicubic)
  };

  cap_luminance_soft_knee(&mut work, f64::from(params.luminosity_cap));
  apply_color_mix_and_brightness(
    &mut work,
    bg,
    params.color_mix_ratio,
    f64::from(params.brightness),
  );
  (work, upscale_filter)
}

/// Renders one monitor canvas (`F`).
#[must_use]
pub fn render_single(cover: &RgbImage, width: u32, height: u32, params: &RenderParams) -> RgbImage {
  let width = width.max(1);
  let height = height.max(1);
  let (mut canvas, upscale_filter) = render_single_core(cover, width, height, params);
  if canvas.width != width || canvas.height != height {
    canvas = resize(&canvas, width, height, upscale_filter);
  }
  if params.dither > 0.0 {
    apply_dither(&mut canvas, f64::from(params.dither));
  }
  canvas
}

/// Compact pre-upscale tile for fast GDI `StretchDIBits` crossfade and deferred full-res expansion.
#[derive(Debug, Clone)]
pub struct SmallTile {
  pub x: i32,
  pub y: i32,
  pub width: u32,
  pub height: u32,
  pub image: Arc<RgbImage>,
}

/// Compact representation of a rendered single- or multi-monitor wallpaper.
#[derive(Debug, Clone)]
pub struct SmallWallpaper {
  pub width: u32,
  pub height: u32,
  pub bg: [u8; 3],
  pub tiles: Vec<SmallTile>,
}

fn render_single_compact(
  cover: &RgbImage,
  width: u32,
  height: u32,
  params: &RenderParams,
) -> RgbImage {
  render_single_core(cover, width, height, params).0
}

/// Renders compact per-monitor tiles (deduplicating identical monitor dimensions).
#[must_use]
pub fn render_small_wallpaper(
  cover: &RgbImage,
  width: u32,
  height: u32,
  tiles: Option<&[MonitorTile]>,
  params: &RenderParams,
) -> SmallWallpaper {
  let width = width.max(1);
  let height = height.max(1);
  let bg = canvas_bg_color(cover, params);
  let mut rendered_cache: Vec<((u32, u32), Arc<RgbImage>)> = Vec::new();
  let mut get_or_render = |tw: u32, th: u32| -> Arc<RgbImage> {
    if let Some((_, existing)) = rendered_cache
      .iter()
      .find(|((w, h), _)| *w == tw && *h == th)
    {
      return Arc::clone(existing);
    }
    let img = Arc::new(render_single_compact(cover, tw, th, params));
    rendered_cache.push(((tw, th), Arc::clone(&img)));
    img
  };

  let small_tiles = match tiles {
    Some(t) => t
      .iter()
      .filter(|tile| tile.width > 0 && tile.height > 0)
      .map(|tile| SmallTile {
        x: tile.x,
        y: tile.y,
        width: tile.width,
        height: tile.height,
        image: get_or_render(tile.width, tile.height),
      })
      .collect(),
    None => vec![SmallTile {
      x: 0,
      y: 0,
      width,
      height,
      image: get_or_render(width, height),
    }],
  };

  SmallWallpaper {
    width,
    height,
    bg,
    tiles: small_tiles,
  }
}

/// Downscales an already-rendered full-resolution wallpaper into a compact [`SmallWallpaper`].
#[must_use]
pub fn small_from_full(
  full: &RgbImage,
  tiles: Option<&[MonitorTile]>,
  max_tile_width: u32,
) -> SmallWallpaper {
  let max_w = max_tile_width.max(1);
  let shrink = |img: &RgbImage| -> Arc<RgbImage> {
    if img.width <= max_w {
      return Arc::new(img.clone());
    }
    let dst_h =
      ((f64::from(img.height) * f64::from(max_w) / f64::from(img.width)).round() as u32).max(1);
    Arc::new(resize(img, max_w, dst_h, Filter::Bilinear))
  };

  let small_tiles = match tiles {
    Some(t) if !t.is_empty() => t
      .iter()
      .filter(|tile| tile.width > 0 && tile.height > 0)
      .map(|tile| {
        let sx = tile.x.max(0) as u32;
        let sy = tile.y.max(0) as u32;
        let cropped = crop(full, sx, sy, tile.width, tile.height);
        SmallTile {
          x: tile.x,
          y: tile.y,
          width: tile.width,
          height: tile.height,
          image: shrink(&cropped),
        }
      })
      .collect(),
    _ => vec![SmallTile {
      x: 0,
      y: 0,
      width: full.width,
      height: full.height,
      image: shrink(full),
    }],
  };

  SmallWallpaper {
    width: full.width,
    height: full.height,
    bg: [0, 0, 0],
    tiles: small_tiles,
  }
}

/// Expands a [`SmallWallpaper`] to full resolution (deduplicating identical tiles).
#[must_use]
pub fn expand_small_wallpaper(small: &SmallWallpaper, params: &RenderParams) -> RgbImage {
  let mut canvas = RgbImage::filled(small.width.max(1), small.height.max(1), small.bg);
  let mut upscaled: Vec<(usize, u32, u32, Arc<RgbImage>)> = Vec::new();
  for tile in &small.tiles {
    if tile.width == 0 || tile.height == 0 {
      continue;
    }
    let ptr = Arc::as_ptr(&tile.image) as usize;
    let full_tile = if let Some((_, _, _, existing)) = upscaled
      .iter()
      .find(|(p, w, h, _)| *p == ptr && *w == tile.width && *h == tile.height)
    {
      Arc::clone(existing)
    } else {
      let expanded = if tile.image.width == tile.width && tile.image.height == tile.height {
        Arc::clone(&tile.image)
      } else {
        Arc::new(resize(
          &tile.image,
          tile.width,
          tile.height,
          Filter::Bilinear,
        ))
      };
      upscaled.push((ptr, tile.width, tile.height, Arc::clone(&expanded)));
      expanded
    };
    paste(&mut canvas, &full_tile, tile.x, tile.y);
  }
  if params.dither > 0.0 {
    apply_dither(&mut canvas, f64::from(params.dither));
  }
  canvas
}

/// Linearly blends two same-sized [`RgbImage`] buffers (`factor` in `0.0..=1.0`).
#[must_use]
pub fn blend_rgb(from: &RgbImage, to: &RgbImage, factor: f64) -> RgbImage {
  let t = factor.clamp(0.0, 1.0);
  if t <= 0.0 && from.width == to.width && from.height == to.height {
    return from.clone();
  }
  if t >= 1.0 || from.width != to.width || from.height != to.height {
    return to.clone();
  }
  let mut out = RgbImage::new(to.width, to.height);
  let weight = (t * 256.0).round() as u32;
  let inv = 256 - weight;
  for ((&a, &b), dst) in from
    .data
    .iter()
    .zip(to.data.iter())
    .zip(out.data.iter_mut())
  {
    *dst = ((u32::from(a) * inv + u32::from(b) * weight + 128) >> 8) as u8;
  }
  out
}

/// Blends two [`SmallWallpaper`] snapshots at compact resolution for interruption handoff.
#[must_use]
pub fn blend_small_wallpaper(
  from: &SmallWallpaper,
  to: &SmallWallpaper,
  factor: f64,
) -> SmallWallpaper {
  let t = factor.clamp(0.0, 1.0);
  if t >= 1.0 || from.tiles.len() != to.tiles.len() {
    return to.clone();
  }
  let matching = from
    .tiles
    .iter()
    .zip(to.tiles.iter())
    .all(|(a, b)| a.x == b.x && a.y == b.y && a.width == b.width && a.height == b.height);
  if !matching {
    return to.clone();
  }
  let weight = (t * 256.0).round() as u32;
  let inv = 256 - weight;
  let bg = [0, 1, 2]
    .map(|c| ((u32::from(from.bg[c]) * inv + u32::from(to.bg[c]) * weight + 128) >> 8) as u8);
  let tiles = from
    .tiles
    .iter()
    .zip(to.tiles.iter())
    .map(|(a, b)| {
      let blended = if a.image.width == b.image.width && a.image.height == b.image.height {
        blend_rgb(&a.image, &b.image, t)
      } else {
        let resized_a = resize(&a.image, b.image.width, b.image.height, Filter::Bilinear);
        blend_rgb(&resized_a, &b.image, t)
      };
      SmallTile {
        x: b.x,
        y: b.y,
        width: b.width,
        height: b.height,
        image: Arc::new(blended),
      }
    })
    .collect();
  SmallWallpaper {
    width: to.width,
    height: to.height,
    bg,
    tiles,
  }
}

/// Renders one ambient glow per monitor tile and composes them onto the virtual desktop canvas (`Te`).
#[must_use]
pub fn render_span(
  cover: &RgbImage,
  width: u32,
  height: u32,
  tiles: &[MonitorTile],
  params: &RenderParams,
) -> RgbImage {
  let mut canvas = RgbImage::filled(width.max(1), height.max(1), canvas_bg_color(cover, params));
  let mut rendered_cache: Vec<((u32, u32), RgbImage)> = Vec::new();
  for tile in tiles {
    if tile.width == 0 || tile.height == 0 {
      continue;
    }
    if let Some((_, existing)) = rendered_cache
      .iter()
      .find(|((w, h), _)| *w == tile.width && *h == tile.height)
    {
      paste(&mut canvas, existing, tile.x, tile.y);
    } else {
      let rendered = render_single(cover, tile.width, tile.height, params);
      paste(&mut canvas, &rendered, tile.x, tile.y);
      rendered_cache.push(((tile.width, tile.height), rendered));
    }
  }
  canvas
}

#[cfg(test)]
mod tests {
  use super::super::config::WallpaperSyncConfig;
  use super::*;

  fn sample_cover() -> RgbImage {
    let mut img = RgbImage::new(64, 64);
    for y in 0..64u32 {
      for x in 0..64u32 {
        let i = (y as usize * 64 + x as usize) * 3;
        img.data[i] = (x * 4).min(255) as u8;
        img.data[i + 1] = (y * 4).min(255) as u8;
        img.data[i + 2] = 180;
      }
    }
    img
  }

  fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
      .write_image(
        &vec![7u8; width as usize * height as usize * 3],
        width,
        height,
        image::ExtendedColorType::Rgb8,
      )
      .unwrap();
    bytes
  }

  #[test]
  fn decode_rgb_accepts_a_cover_and_refuses_oversized_dimensions() {
    let cover = decode_rgb(&png(1, 1)).unwrap();
    assert_eq!(
      (cover.width, cover.height, cover.data),
      (1, 1, vec![7, 7, 7])
    );
    assert!(matches!(
      decode_rgb(&png(8192, 1)),
      Err(image::ImageError::Limits(_))
    ));
  }

  #[test]
  fn darken_color_caps_perceived_luminance() {
    let dark = darken_color([255, 255, 255], 0.5, 0.9);
    let lum = perceived_luminance([f64::from(dark[0]), f64::from(dark[1]), f64::from(dark[2])]);
    assert!(lum < 0.5, "luminance {lum}");
    assert_eq!(darken_color([10, 20, 30], 0.5, 0.9), [10, 20, 30]);
  }

  #[test]
  fn resizes_produce_requested_dimensions_and_preserve_solid_colors() {
    let solid = RgbImage::filled(32, 24, [42, 128, 210]);
    for filter in [Filter::Bilinear, Filter::Bicubic, Filter::Lanczos] {
      let out = resize(&solid, 48, 30, filter);
      assert_eq!((out.width, out.height), (48, 30));
      assert!(
        out
          .data
          .as_chunks::<3>()
          .0
          .iter()
          .all(|p| *p == [42, 128, 210])
      );
    }
  }

  #[test]
  fn gaussian_blur_smooths_step_edge() {
    let mut img = RgbImage::new(21, 1);
    for x in 10..21 {
      img.data[x * 3] = 200;
    }
    let blurred = gaussian_blur(&img, 3.0);
    assert!(blurred.data[0] < blurred.data[10 * 3]);
    assert!(blurred.data[10 * 3] < 200);
  }

  #[test]
  fn dither_is_deterministic_and_modifies_flat_surface_subtly() {
    let mut a = RgbImage::filled(64, 64, [100, 100, 100]);
    let mut b = a.clone();
    apply_dither(&mut a, 4.0);
    apply_dither(&mut b, 4.0);
    assert_eq!(a, b);
    assert!(a.data.iter().any(|&v| v != 100));
    assert!(a.data.iter().all(|&v| (80..=120).contains(&v)));
  }

  #[test]
  fn render_single_and_span_produce_expected_sizes() {
    let cover = sample_cover();
    let params = WallpaperSyncConfig::default().render_params();
    let single = render_single(&cover, 320, 180, &params);
    assert_eq!((single.width, single.height), (320, 180));
    assert_eq!(single.data.len(), 320 * 180 * 3);

    let tiles = [
      MonitorTile {
        x: 0,
        y: 0,
        width: 160,
        height: 120,
      },
      MonitorTile {
        x: 160,
        y: 0,
        width: 160,
        height: 120,
      },
    ];
    let span = render_span(&cover, 320, 120, &tiles, &params);
    assert_eq!((span.width, span.height), (320, 120));
    assert_eq!(span.data.len(), 320 * 120 * 3);
  }

  #[test]
  fn bmp_24_writes_valid_header_padding_and_bottom_up_bgr() {
    // 1x2 image (row = 3 bytes -> padded to 4 bytes; total pixels = 8 bytes).
    let img = RgbImage {
      width: 1,
      height: 2,
      data: vec![
        10, 20, 30, // top row RGB
        40, 50, 60, // bottom row RGB
      ],
    };
    let bmp = encode_bmp_24(&img);
    assert_eq!(&bmp[0..2], b"BM");
    assert_eq!(bmp.len(), 54 + 8);
    assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), 62);
    // Bottom-up: row 0 in BMP is bottom row in BGR.
    assert_eq!(&bmp[54..58], &[60, 50, 40, 0]);
    assert_eq!(&bmp[58..62], &[30, 20, 10, 0]);
  }

  #[test]
  fn default_preset_preserves_spatial_color_variation() {
    // High-contrast 4-quadrant cover (purple, teal, gold, magenta) rendered at 320x180.
    let mut cover = RgbImage::new(64, 64);
    for y in 0..64u32 {
      for x in 0..64u32 {
        let idx = (y as usize * 64 + x as usize) * 3;
        let rgb = match (x < 32, y < 32) {
          (true, true) => [90, 40, 200],
          (false, true) => [20, 180, 190],
          (true, false) => [230, 140, 40],
          (false, false) => [210, 50, 140],
        };
        cover.data[idx..idx + 3].copy_from_slice(&rgb);
      }
    }
    let params = WallpaperSyncConfig::default().render_params();
    let out = render_single(&cover, 320, 180, &params);
    let mut min_c = [255u8; 3];
    let mut max_c = [0u8; 3];
    for px in out.data.as_chunks::<3>().0 {
      for c in 0..3 {
        min_c[c] = min_c[c].min(px[c]);
        max_c[c] = max_c[c].max(px[c]);
      }
    }
    let span = (0..3).map(|c| max_c[c] - min_c[c]).max().unwrap_or(0);
    assert!(
      span >= 20,
      "expected visible spatial variation, got span={span}"
    );
  }

  #[test]
  fn rgba_to_rgb_converts_valid_and_rejects_mismatched_lengths() {
    assert!(rgba_to_rgb(0, 2, &[0; 8]).is_none());
    assert!(rgba_to_rgb(2, 2, &[0; 12]).is_none());
    let rgb = rgba_to_rgb(2, 1, &[200, 100, 50, 255, 255, 0, 255, 0]).unwrap();
    assert_eq!(rgb.width, 2);
    assert_eq!(rgb.height, 1);
    assert_eq!(rgb.data, vec![200, 100, 50, 0, 0, 0]);
  }

  #[test]
  fn render_single_1080p_default_preserves_size_and_variation() {
    let mut cover = RgbImage::new(64, 64);
    for y in 0..64u32 {
      for x in 0..64u32 {
        let idx = (y as usize * 64 + x as usize) * 3;
        let rgb = match (x < 32, y < 32) {
          (true, true) => [90, 40, 200],
          (false, true) => [20, 180, 190],
          (true, false) => [230, 140, 40],
          (false, false) => [210, 50, 140],
        };
        cover.data[idx..idx + 3].copy_from_slice(&rgb);
      }
    }
    let params = WallpaperSyncConfig::default().render_params();
    let out = render_single(&cover, 1920, 1080, &params);
    assert_eq!((out.width, out.height), (1920, 1080));
    let mut min_c = [255u8; 3];
    let mut max_c = [0u8; 3];
    for px in out.data.as_chunks::<3>().0 {
      for c in 0..3 {
        min_c[c] = min_c[c].min(px[c]);
        max_c[c] = max_c[c].max(px[c]);
      }
    }
    let span = (0..3).map(|c| max_c[c] - min_c[c]).max().unwrap_or(0);
    assert!(
      span >= 20,
      "expected visible spatial variation at 1080p, got span={span}"
    );
    assert!(max_c.iter().copied().max().unwrap_or(0) > 20);
  }

  #[test]
  fn render_small_wallpaper_deduplicates_identical_span_tiles_and_expands() {
    let cover = sample_cover();
    let params = WallpaperSyncConfig::default().render_params();
    let tiles = [
      MonitorTile {
        x: 0,
        y: 0,
        width: 640,
        height: 360,
      },
      MonitorTile {
        x: 640,
        y: 0,
        width: 640,
        height: 360,
      },
    ];
    let small = render_small_wallpaper(&cover, 1280, 360, Some(&tiles), &params);
    assert_eq!(small.tiles.len(), 2);
    assert!(Arc::ptr_eq(&small.tiles[0].image, &small.tiles[1].image));
    assert_eq!(small.tiles[0].image.width, 320);

    let expanded = expand_small_wallpaper(&small, &params);
    assert_eq!((expanded.width, expanded.height), (1280, 360));
    assert_eq!(expanded.data.len(), 1280 * 360 * 3);
  }

  #[test]
  fn blend_small_wallpaper_interpolates_endpoints_and_midpoint() {
    let a = SmallWallpaper {
      width: 4,
      height: 4,
      bg: [0, 0, 0],
      tiles: vec![SmallTile {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
        image: Arc::new(RgbImage::filled(2, 2, [0, 100, 200])),
      }],
    };
    let b = SmallWallpaper {
      width: 4,
      height: 4,
      bg: [100, 100, 100],
      tiles: vec![SmallTile {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
        image: Arc::new(RgbImage::filled(2, 2, [200, 100, 0])),
      }],
    };
    let mid = blend_small_wallpaper(&a, &b, 0.5);
    assert_eq!(mid.bg, [50, 50, 50]);
    assert_eq!(&mid.tiles[0].image.data[0..3], &[100, 100, 100]);
    let end = blend_small_wallpaper(&a, &b, 1.0);
    assert_eq!(&end.tiles[0].image.data[0..3], &[200, 100, 0]);
  }

  #[test]
  fn small_from_full_clamps_out_of_bounds_tiles_without_panicking() {
    let full = RgbImage::filled(16, 16, [12, 34, 56]);
    let tiles = [MonitorTile {
      x: 32,
      y: 32,
      width: 16,
      height: 16,
    }];
    let small = small_from_full(&full, Some(&tiles), 8);
    assert_eq!(small.tiles.len(), 1);
    assert_eq!(&small.tiles[0].image.data[0..3], &[12, 34, 56]);
  }

  #[test]
  fn vibrant_average_color_favors_vivid_accent_and_keeps_bw_neutral() {
    let mut dark_with_accent = RgbImage::filled(10, 10, [15, 15, 15]);
    for px in dark_with_accent
      .data
      .as_chunks_mut::<3>()
      .0
      .iter_mut()
      .take(15)
    {
      *px = [30, 110, 235];
    }
    let accent = vibrant_average_color(&dark_with_accent);
    assert!(
      accent[2] > accent[0].saturating_add(100) && accent[2] > 160,
      "expected blue accent to dominate, got {accent:?}"
    );

    let mut bw_with_tint = RgbImage::filled(10, 10, [120, 120, 120]);
    bw_with_tint.data[0..3].copy_from_slice(&[126, 120, 118]);
    let neutral = vibrant_average_color(&bw_with_tint);
    let spread =
      neutral.iter().copied().max().unwrap_or(0) - neutral.iter().copied().min().unwrap_or(0);
    assert!(
      spread <= 4,
      "expected near-neutral average, got {neutral:?}"
    );

    assert_eq!(
      vibrant_average_color(&RgbImage::filled(4, 4, [40, 120, 200])),
      [40, 120, 200]
    );
  }

  #[test]
  fn cap_luminance_soft_knee_tames_white_and_preserves_dark_and_hue() {
    let mut white = RgbImage::filled(2, 2, [255, 255, 255]);
    cap_luminance_soft_knee(&mut white, 0.5);
    let white_px = &white.data[0..3];
    let white_lum = perceived_luminance([
      f64::from(white_px[0]),
      f64::from(white_px[1]),
      f64::from(white_px[2]),
    ]);
    assert!(
      white_lum < 0.5,
      "expected capped white < 0.5, got {white_lum}"
    );

    let mut dark = RgbImage::filled(2, 2, [60, 40, 90]);
    cap_luminance_soft_knee(&mut dark, 0.5);
    assert_eq!(&dark.data[0..3], &[60, 40, 90]);

    let mut ramp = RgbImage {
      width: 3,
      height: 1,
      data: vec![210, 140, 100, 230, 160, 120, 255, 190, 150],
    };
    cap_luminance_soft_knee(&mut ramp, 0.5);
    let lums: Vec<f64> = ramp
      .data
      .as_chunks::<3>()
      .0
      .iter()
      .map(|px| {
        assert!(px[0] > px[1] && px[1] > px[2], "hue shifted: {px:?}");
        perceived_luminance([f64::from(px[0]), f64::from(px[1]), f64::from(px[2])])
      })
      .collect();
    assert!(
      lums[0] < lums[1] && lums[1] < lums[2],
      "expected monotonic ramp, got {lums:?}"
    );

    let mut uncapped = RgbImage::filled(1, 1, [255, 255, 255]);
    cap_luminance_soft_knee(&mut uncapped, 1.0);
    assert_eq!(&uncapped.data[0..3], &[255, 255, 255]);
  }

  #[test]
  fn render_single_tames_pure_white_cover_even_without_color_mix() {
    let cover = RgbImage::filled(64, 64, [255, 255, 255]);
    let mut params = WallpaperSyncConfig::default().render_params();
    params.color_mix_ratio = 0;
    params.brightness = 1.0;
    params.luminosity_cap = 0.5;
    params.dither = 0.0;

    let out = render_single(&cover, 320, 180, &params);
    let max_lum = out
      .data
      .as_chunks::<3>()
      .0
      .iter()
      .map(|px| perceived_luminance([f64::from(px[0]), f64::from(px[1]), f64::from(px[2])]))
      .fold(0.0f64, f64::max);
    assert!(max_lum < 0.5, "expected max lum < 0.5, got {max_lum}");
  }

  #[test]
  fn render_single_and_compact_expand_produce_consistent_output() {
    let cover = sample_cover();
    let mut params = WallpaperSyncConfig::default().render_params();
    params.dither = 0.8;

    let full = render_single(&cover, 640, 360, &params);
    let small = render_small_wallpaper(&cover, 640, 360, None, &params);
    let expanded = expand_small_wallpaper(&small, &params);
    assert_eq!(full, expanded);
  }
}
