//! Covers: bounded memory cache, asynchronous loading through the core, decoding at display size.

use crate::backend::{Backend, LOCAL_BASE_URL, local_url};
use iced::advanced::image::{Allocation, Renderer};
use iced::widget::image::Handle;
use image::imageops::FilterType;
use riff_core::net::allowlist::is_cover_host;
use riff_core::util::{card_candidates, cover_candidates};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::{Url, form_urlencoded};

/// Memory budget of the images the screen asks for (decision 5).
pub const BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Memory kept for the images it no longer asks for: going back to the page before shows its covers at once.
pub const OFF_SCREEN_BYTES: usize = 16 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 6;
/// Covers sent to the graphics card per frame, each a short wait on the UI thread. More than [`MAX_IN_FLIGHT`]: a frame
/// takes all that arrived since the one before.
pub const UPLOADS_PER_FRAME: usize = 8;
/// Same before the first frame of a window: nothing moves yet, and the covers loaded while it opened come all at once.
pub const UPLOADS_AT_START: usize = 64;
/// From this size, iced sends an image from a thread of its own.
const OFF_THREAD_BYTES: usize = 2 * 1024 * 1024;
/// Quality of the covers kept compressed, without subsampling: the difference does not show.
const PACKED_QUALITY: u8 = 95;
/// Waits before a failed image is asked again: first, second, third, then every following failure. The first one is
/// longer than the rest the core gives to a host it could not reach.
const RETRY_DELAYS: [Duration; 4] = [
  Duration::from_secs(5),
  Duration::from_secs(30),
  Duration::from_secs(120),
  Duration::from_secs(600),
];
/// Decoding sizes, in pixels: about twice the display size to stay sharp on a 200 % screen.
pub const SIZE_ROW: u32 = 96;
/// A quarter of a mosaic, or a small tile.
pub const SIZE_TILE: u32 = 160;
/// A card of a grid.
pub const SIZE_GRID: u32 = 300;
/// The current track: also the source of the blurred backgrounds and of the system media session, never cut.
pub const SIZE_CARD: u32 = 320;
pub const SIZE_HERO: u32 = 560;
/// Banner of an artist page, across the whole page.
pub const SIZE_BANNER: u32 = 1920;
/// Sides of the large cover of the current track, the best image there is, cut to a square at the size it is drawn: see
/// [`full_size`]. Also that of the image to share.
pub const FULL_SIZES: [u32; 4] = [480, 720, 960, 1200];

/// Sizes drawn only as squares, by the dozen: the sides a square would hide are cut before they take memory.
const SQUARE_SIZES: [u32; 3] = [SIZE_ROW, SIZE_TILE, SIZE_GRID];

/// Decoding size of a card or tile drawn on `side` logical pixels.
#[must_use]
pub fn card_size(side: f32) -> u32 {
  if side * 2.0 <= SIZE_TILE as f32 {
    SIZE_TILE
  } else {
    SIZE_GRID
  }
}

/// Size of [`FULL_SIZES`] for a cover drawn on `side` physical pixels.
#[must_use]
pub fn full_size(side: f32) -> u32 {
  let [.., largest] = FULL_SIZES;
  let fits = |size: &u32| *size as f32 >= side;
  FULL_SIZES.into_iter().find(fits).unwrap_or(largest)
}

/// Image at the given size.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageKey {
  pub url: String,
  pub size: u32,
}

impl ImageKey {
  #[must_use]
  pub fn new(url: &str, size: u32) -> Self {
    Self {
      url: url.to_string(),
      size,
    }
  }
}

/// Decoded image.
#[derive(Debug, Clone)]
pub struct Decoded {
  pub width: u32,
  pub height: u32,
  pub rgba: Vec<u8>,
}

/// Place of a cover in the texture iced shares between the images, kept as long as this lives.
#[derive(Debug, Clone)]
struct Texture {
  window: u64,
  _allocation: Allocation,
}

#[derive(Debug, Clone)]
struct Entry {
  handle: Handle,
  /// The same cover compressed, under the same identifier: takes the place of `handle` once there is a texture.
  packed: Option<Handle>,
  texture: RefCell<Option<Texture>>,
  size: (u32, u32),
  /// Size of its pixels, in memory or in the texture.
  bytes: usize,
  used: u64,
}

impl Entry {
  /// iced finds an image by its identifier, whatever the handle holds: the pixels are not needed any more.
  fn drop_pixels(&mut self) {
    if self.texture.get_mut().is_some()
      && let Some(packed) = self.packed.take()
    {
      self.handle = packed;
    }
  }
}

#[derive(Debug, Clone, Copy)]
struct Failure {
  at: Instant,
  attempts: usize,
}

impl Failure {
  fn due(&self) -> Instant {
    self.at + RETRY_DELAYS[self.attempts.saturating_sub(1).min(RETRY_DELAYS.len() - 1)]
  }

  fn retry_allowed(&self, now: Instant) -> bool {
    now >= self.due()
  }
}

/// Cover cache. Eviction removes the least recently requested images, never one the screen asks for.
#[derive(Debug, Clone, Default)]
pub struct ImageCache {
  entries: HashMap<ImageKey, Entry>,
  in_flight: HashSet<ImageKey>,
  failed: HashMap<ImageKey, Failure>,
  wanted_clock: u64,
  total: usize,
  clock: u64,
  budget: Option<usize>,
  /// When the wake given by [`ImageCache::retry_in`] comes.
  retry_at: Option<Instant>,
}

impl ImageCache {
  /// Cache with a given budget, for tests.
  #[must_use]
  pub fn with_budget(budget: usize) -> Self {
    Self {
      budget: Some(budget),
      ..Self::default()
    }
  }

  #[must_use]
  pub fn get(&self, key: &ImageKey) -> Option<&Handle> {
    self.entries.get(key).map(|entry| &entry.handle)
  }

  /// Width and height in pixels of the decoded image.
  #[must_use]
  pub fn dimensions(&self, key: &ImageKey) -> Option<(u32, u32)> {
    self.entries.get(key).map(|entry| entry.size)
  }

  /// Bytes kept in memory.
  #[must_use]
  pub const fn total_bytes(&self) -> usize {
    self.total
  }

  /// Marks wanted images as recent, frees those left too long, and returns those to load, in the requested order.
  /// Only the longest prefix of `wanted` that fits the budget is kept and loaded.
  /// A failed image is returned again once its delay has passed, if it is still wanted: see [`ImageCache::retry_in`].
  pub fn request(&mut self, wanted: &[ImageKey], now: Instant) -> Vec<ImageKey> {
    self.entries.values_mut().for_each(Entry::drop_pixels);
    self.clock += 1;
    self.wanted_clock = self.clock;
    let budget = self.budget.unwrap_or(BUDGET_BYTES);
    let mut starts = Vec::new();
    let mut protected = 0usize;
    for (rank, key) in wanted.iter().enumerate() {
      // Protected prefix: keys that fit the budget, the first one always. The rest stays
      // evictable and is never loaded, so nothing is loaded just to be evicted again.
      let cost = self.entries.get(key).map_or_else(
        || {
          (key.size as usize)
            .saturating_mul(key.size as usize)
            .saturating_mul(4)
        },
        |entry| entry.bytes,
      );
      protected = protected.saturating_add(cost);
      if rank > 0 && protected > budget {
        break;
      }
      if let Some(entry) = self.entries.get_mut(key) {
        entry.used = self.clock;
      } else if self.in_flight.len() < MAX_IN_FLIGHT
        && !self.in_flight.contains(key)
        && self
          .failed
          .get(key)
          .is_none_or(|failure| failure.retry_allowed(now))
      {
        self.in_flight.insert(key.clone());
        starts.push(key.clone());
      }
    }
    self.evict();
    starts
  }

  /// Keeps a decoded image, then evicts until the budget is met. The most recent image stays.
  pub fn insert(&mut self, key: ImageKey, decoded: Decoded) {
    self.insert_packed(key, decoded, None);
  }

  /// Same for a cover that may also come compressed ([`pack`]): its pixels then leave the memory once they are in a
  /// texture.
  pub fn insert_packed(&mut self, key: ImageKey, decoded: Decoded, jpeg: Option<Vec<u8>>) {
    self.in_flight.remove(&key);
    self.failed.remove(&key);
    self.clock += 1;
    let bytes = decoded.rgba.len();
    let size = (decoded.width, decoded.height);
    let handle = Handle::from_rgba(decoded.width, decoded.height, decoded.rgba);
    let packed = jpeg.map(|jpeg| Handle::Bytes(handle.id(), jpeg.into()));
    if let Some(old) = self.entries.insert(
      key,
      Entry {
        handle,
        packed,
        texture: RefCell::default(),
        size,
        bytes,
        used: self.clock,
      },
    ) {
      self.total -= old.bytes;
    }
    self.total += bytes;
    self.evict();
  }

  /// Sends to `renderer`, which draws `window`, at most `limit` covers it does not hold yet, and returns their number.
  /// `load_image` waits for each copy, so that they all go through the same staging buffer. Left to the drawing, each
  /// cover of a frame needs a buffer that iced never frees.
  pub fn upload(
    &self,
    renderer: &impl Renderer<Handle = Handle>,
    window: u64,
    limit: usize,
  ) -> usize {
    let mut sent = 0;
    for entry in self.entries.values() {
      let mut texture = entry.texture.borrow_mut();
      let held = texture.as_ref().is_some_and(|held| held.window == window);
      if held || entry.bytes >= OFF_THREAD_BYTES {
        continue;
      }
      if sent == limit {
        break;
      }
      sent += 1;
      let mut loaded = renderer.load_image(&entry.handle);
      if let Some(packed) = &entry.packed {
        // The first allocation holds the pixels: a second one, of the same texture, does not.
        drop(loaded);
        loaded = renderer.load_image(packed);
      }
      match loaded {
        Ok(allocation) => {
          *texture = Some(Texture {
            window,
            _allocation: allocation,
          });
        }
        Err(reason) => tracing::debug!(%reason, "cover texture"),
      }
    }
    sent
  }

  /// An unreadable image is asked again after a growing delay, see `request`.
  pub fn failed(&mut self, key: ImageKey, now: Instant) {
    self.in_flight.remove(&key);
    let attempts = self.failed.get(&key).map_or(0, |failure| failure.attempts);
    self.failed.insert(
      key,
      Failure {
        at: now,
        attempts: attempts.saturating_add(1),
      },
    );
  }

  /// Time until the next failed image may be asked again: the caller makes a new request then, even if nothing else
  /// happens. `None`: a wake already given comes first.
  pub fn retry_in(&mut self, now: Instant) -> Option<Duration> {
    let due = self
      .failed
      .values()
      .map(Failure::due)
      .filter(|due| *due > now)
      .min()?;
    if self.retry_at.is_some_and(|at| at > now && at <= due) {
      return None;
    }
    self.retry_at = Some(due);
    Some(due - now)
  }

  /// Frees every decoded image of `size` pixels that is not in `keep`: a size decoded only while a view is shown.
  pub fn release_size(&mut self, size: u32, keep: &[ImageKey]) {
    let freed: Vec<ImageKey> = self
      .entries
      .keys()
      .filter(|key| key.size == size && !keep.contains(key))
      .cloned()
      .collect();
    for key in freed {
      if let Some(entry) = self.entries.remove(&key) {
        self.total -= entry.bytes;
      }
    }
  }

  /// Frees every large cover ([`FULL_SIZES`]) that is not in `keep`.
  pub fn release_full(&mut self, keep: &[ImageKey]) {
    for size in FULL_SIZES {
      self.release_size(size, keep);
    }
  }

  /// The cover at `url` for a card or tile drawn on `side` logical pixels: at its size, else at another one still in
  /// memory.
  #[must_use]
  pub fn card(&self, url: &str, side: f32) -> Option<&Handle> {
    [card_size(side), SIZE_GRID, SIZE_CARD, SIZE_TILE]
      .into_iter()
      .find_map(|size| self.get(&ImageKey::new(url, size)))
  }

  /// The large cover at `url`: at the size `wanted`, else at another one still in memory.
  #[must_use]
  pub fn full(&self, url: &str, wanted: u32) -> Option<&Handle> {
    std::iter::once(wanted)
      .chain(FULL_SIZES.into_iter().rev())
      .find_map(|size| self.get(&ImageKey::new(url, size)))
  }

  /// The last try to load `key` failed.
  #[must_use]
  pub fn has_failed(&self, key: &ImageKey) -> bool {
    self.failed.contains_key(key)
  }

  /// Frees every decoded image.
  pub fn clear(&mut self) {
    self.entries.clear();
    self.total = 0;
  }

  /// Forgets every failure: the next request asks for those images again.
  pub fn clear_failures(&mut self) {
    self.failed.clear();
  }

  fn evict(&mut self) {
    let budget = self.budget.unwrap_or(BUDGET_BYTES);
    let wanted_clock = self.wanted_clock;
    let left = |entry: &Entry| wanted_clock == 0 || entry.used < wanted_clock;
    let mut off_screen: usize = self
      .entries
      .values()
      .filter(|entry| left(entry))
      .map(|entry| entry.bytes)
      .sum();
    while (self.total > budget || off_screen > OFF_SCREEN_BYTES) && self.entries.len() > 1 {
      let oldest = self
        .entries
        .iter()
        .filter(|(_, entry)| left(entry))
        .min_by_key(|(_, entry)| entry.used)
        .map(|(key, _)| key.clone());
      let Some(entry) = oldest.and_then(|key| self.entries.remove(&key)) else {
        return;
      };
      self.total -= entry.bytes;
      off_screen -= entry.bytes;
    }
  }
}

/// Compresses a cover of the lists and cards, about 10 KB for a card. `None`: another size, or transparent parts, which
/// JPEG would fill.
#[must_use]
pub fn pack(decoded: &Decoded, size: u32) -> Option<Vec<u8>> {
  let pixels = decoded.rgba.as_chunks::<4>().0;
  if !SQUARE_SIZES.contains(&size) || pixels.iter().any(|pixel| pixel[3] != u8::MAX) {
    return None;
  }
  let rgb: Vec<u8> = pixels
    .iter()
    .flat_map(|&[red, green, blue, _]| [red, green, blue])
    .collect();
  let mut jpeg = Vec::new();
  image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, PACKED_QUALITY)
    .encode(
      &rgb,
      decoded.width,
      decoded.height,
      image::ExtendedColorType::Rgb8,
    )
    .ok()?;
  jpeg.shrink_to_fit();
  Some(jpeg)
}

/// Decodes and shrinks to `size` pixels. A picture up to 16:9 is shown cut to a square: `size` is its smaller side, so
/// that this square stays sharp. A wider one has at most `size` pixels. Slow computation: run it off the UI thread.
///
/// # Errors
/// Image illisible.
pub fn decode(bytes: &[u8], size: u32) -> Result<Decoded, image::ImageError> {
  let image = read_image(bytes)?;
  if FULL_SIZES.contains(&size) {
    return Ok(raw(square(image, size)));
  }
  let (width, height) = (image.width(), image.height());
  let (short, long) = (width.min(height), width.max(height));
  let cut = long * 9 <= short * 16 + 16;
  let (image, width, height) = if cut && SQUARE_SIZES.contains(&size) {
    let (x, y) = ((width - short) / 2, (height - short) / 2);
    (image.crop_imm(x, y, short, short), short, short)
  } else {
    (image, width, height)
  };
  let side = if cut { short } else { long };
  Ok(raw(if side > size {
    let scaled = |length: u32| (length * size).div_ceil(side).max(1);
    image.resize(scaled(width), scaled(height), FilterType::Triangle)
  } else {
    image
  }))
}

/// The middle square of `image`, at most `side` pixels wide.
fn square(image: image::DynamicImage, side: u32) -> image::DynamicImage {
  let short = image.width().min(image.height());
  let (x, y) = ((image.width() - short) / 2, (image.height() - short) / 2);
  let cut = image.crop_imm(x, y, short, short);
  if short > side {
    cut.resize_exact(side, side, FilterType::Lanczos3)
  } else {
    cut
  }
}

fn raw(image: image::DynamicImage) -> Decoded {
  let rgba = image.into_rgba8();
  Decoded {
    width: rgba.width(),
    height: rgba.height(),
    rgba: rgba.into_raw(),
  }
}

/// Decodes a cover: its size and memory are bounded, a tiny file may announce a huge image.
///
/// # Errors
/// Unreadable or oversized image.
pub fn read_image(bytes: &[u8]) -> Result<image::DynamicImage, image::ImageError> {
  let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
  let mut limits = image::Limits::default();
  limits.max_image_width = Some(4096);
  limits.max_image_height = Some(4096);
  limits.max_alloc = Some(64 * 1024 * 1024);
  reader.limits(limits);
  Ok(without_black_bars(reader.decode()?))
}

/// Black that JPEG noise may lighten.
const BLACK_MAX: u8 = 24;
/// Left and right bars may differ by this share of the width.
const BAR_ASYMMETRY: u32 = 50;

/// YouTube pads its 4:3 thumbnails (`hqdefault.jpg`) with a black band of 1/8 of the height above and below the 16:9
/// picture, which may itself hold black bars left and right. Every other shape, square covers first, stays as it is.
fn without_black_bars(image: image::DynamicImage) -> image::DynamicImage {
  use image::GenericImageView;
  let (width, height) = image.dimensions();
  let black = |x: u32, y: u32| image.get_pixel(x, y).0[..3].iter().all(|c| *c <= BLACK_MAX);
  let (top, height) = if width >= 64 && width * 3 == height * 4 {
    let band = height / 8;
    // The rows next to the picture carry its JPEG blocks: they are cut but not judged.
    let judged = band - band / 5;
    let bands = (0..judged).chain(height - judged..height);
    if !bands.clone().all(|y| (0..width).all(|x| black(x, y))) {
      return image;
    }
    (band, height - 2 * band)
  } else if width >= 64 && (width * 9).abs_diff(height * 16) <= 16 {
    (0, height)
  } else {
    return image;
  };
  let column = |x: &u32| (top..top + height).all(|y| black(*x, y));
  let left = (0..width / 2).take_while(column).count() as u32;
  let right = (width / 2..width).rev().take_while(column).count() as u32;
  let bar = if left.abs_diff(right) <= width / BAR_ASYMMETRY && left.max(right) < width * 2 / 5 {
    left.max(right)
  } else {
    0
  };
  if (top, bar) == (0, 0) {
    return image;
  }
  image.crop_imm(bar, top, width - 2 * bar, height)
}

fn proxied(url: &str) -> String {
  let query: String = form_urlencoded::Serializer::new(String::new())
    .append_pair("url", url)
    .finish();
  format!("{LOCAL_BASE_URL}/api/image-proxy?{query}")
}

/// Where to read a cover's bytes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageOrigin {
  /// `riff://local/...` URL resolved by the core: network and disk cache go through it.
  Core(String),
  File(std::path::PathBuf),
}

/// Local routes whose reply is an image: the only ones a cover URL may reach.
pub const IMAGE_ROUTES: [&str; 3] = [
  "/api/image-proxy",
  "/api/local-thumbnail",
  "/api/brand-icon",
];
/// Largest local cover file read: the decoding limit (`max_alloc`) cannot decode a bigger one anyway.
pub const IMAGE_FILE_MAX_BYTES: u64 = 64 * 1024 * 1024;
const PEER_COVER_MAX_CHARS: usize = 2048;
/// JSON keys that hold a cover or an image location.
pub const MEDIA_KEYS: [&str; 8] = [
  "thumbnail",
  "cover",
  "localThumbnail",
  "image",
  "artworkUrl",
  "avatar",
  "banner",
  "thumb",
];

/// Local URL (after [`local_url`]) that targets one of `routes`, else `None`.
fn local_route(url: &str, routes: &[&str]) -> Option<String> {
  let rewritten = local_url(url);
  let parsed = Url::parse(&rewritten).ok()?;
  (parsed.scheme() == "riff"
    && parsed.host_str() == Some("local")
    && routes.contains(&parsed.path()))
  .then_some(rewritten)
}

/// A file Riff may read as a cover: a local disk path, never a network or device path.
#[must_use]
pub fn local_image_path(path: &std::path::Path) -> bool {
  #[cfg(windows)]
  {
    use std::path::{Component, Prefix};
    path.is_absolute()
      && matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
          if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
      )
  }
  #[cfg(not(windows))]
  {
    path.is_absolute()
  }
}

/// Classifies a cover URL: local, file, or remote through `/api/image-proxy`.
/// A local URL outside [`IMAGE_ROUTES`] and a network or device path give `None`.
#[must_use]
pub fn origin_of(url: &str) -> Option<ImageOrigin> {
  if local_url(url).starts_with(LOCAL_BASE_URL) {
    return local_route(url, &IMAGE_ROUTES).map(ImageOrigin::Core);
  }
  if url.starts_with("http://") || url.starts_with("https://") {
    return Some(ImageOrigin::Core(proxied(url)));
  }
  if url.starts_with("file:") {
    let parsed = Url::parse(url).ok()?;
    if parsed.host_str().is_some_and(|host| !host.is_empty()) {
      return None;
    }
    return parsed
      .to_file_path()
      .ok()
      .filter(|path| local_image_path(path))
      .map(ImageOrigin::File);
  }
  if url.contains("://") || url.starts_with("data:") || url.is_empty() {
    return None;
  }
  let path = std::path::PathBuf::from(url);
  local_image_path(&path).then_some(ImageOrigin::File(path))
}

/// Cover received from a jam participant or a plugin: kept only on an image CDN of `COVER_HOSTS`.
#[must_use]
pub fn peer_cover(url: &str) -> Option<String> {
  if url.chars().count() > PEER_COVER_MAX_CHARS || url.chars().any(char::is_control) {
    return None;
  }
  let parsed = Url::parse(url).ok()?;
  let plain = matches!(parsed.scheme(), "http" | "https")
    && parsed.username().is_empty()
    && parsed.password().is_none()
    && parsed.port().is_none();
  let on_cdn = matches!(parsed.host(), Some(url::Host::Domain(host)) if is_cover_host(host));
  (plain && on_cdn).then(|| parsed.to_string())
}

/// Track link received from a peer or a plugin: https on a host of the `Service` list.
#[must_use]
pub fn service_url(url: &str) -> Option<String> {
  let parsed = Url::parse(url).ok()?;
  (parsed.scheme() == "https"
    && parsed
      .host_str()
      .is_some_and(riff_core::net::allowlist::is_allowed))
  .then(|| parsed.to_string())
}

/// Folder test, case-insensitive on Windows, without any `..` component.
fn is_under(path: &std::path::Path, folder: &std::path::Path) -> bool {
  if path
    .components()
    .any(|part| matches!(part, std::path::Component::ParentDir))
  {
    return false;
  }
  if cfg!(windows) {
    let lower =
      |path: &std::path::Path| std::path::PathBuf::from(path.to_string_lossy().to_lowercase());
    lower(path).starts_with(lower(folder))
  } else {
    path.starts_with(folder)
  }
}

/// True unless the URL is a `brand-icon` route whose `name` is not a brand Riff draws.
fn known_brand_icon(local: &str) -> bool {
  let Ok(parsed) = Url::parse(local) else {
    return false;
  };
  if parsed.path() != "/api/brand-icon" {
    return true;
  }
  parsed.query_pairs().any(|(key, name)| {
    let brand: String = name
      .to_ascii_lowercase()
      .chars()
      .filter(char::is_ascii_alphanumeric)
      .collect();
    key == "name" && !riff_core::covers::brand_icon_color(&brand).is_empty()
  })
}

/// Cover coming from an imported file (playlists JSON, account file): the CDNs of
/// [`peer_cover`], Riff's own thumbnail and brand routes, or a file in Riff's cover folders.
#[must_use]
pub fn imported_cover(url: &str) -> Option<String> {
  if let Some(kept) = peer_cover(url) {
    return Some(kept);
  }
  if local_url(url).starts_with(LOCAL_BASE_URL) {
    let rewritten = local_route(url, &["/api/local-thumbnail", "/api/brand-icon"])?;
    return known_brand_icon(&rewritten).then_some(rewritten);
  }
  let ImageOrigin::File(path) = origin_of(url)? else {
    return None;
  };
  let folders = [
    riff_core::paths::local_covers_dir(),
    riff_core::paths::thumbnails_dir(),
  ];
  folders
    .iter()
    .any(|folder| is_under(&path, folder))
    .then(|| url.to_string())
}

/// Walks a JSON value: every string under a [`MEDIA_KEYS`] key goes through `keep`, which
/// returns the value to store or `None` to remove the key.
pub fn confine_media(value: &mut Value, keep: fn(&str) -> Option<String>) {
  match value {
    Value::Object(map) => map.retain(|key, item| {
      if MEDIA_KEYS.contains(&key.as_str())
        && let Value::String(text) = item
      {
        return match keep(text) {
          Some(kept) => {
            *text = kept;
            true
          }
          None => false,
        };
      }
      confine_media(item, keep);
      true
    }),
    Value::Array(items) => items.iter_mut().for_each(|item| confine_media(item, keep)),
    _ => {}
  }
}

/// Starts with a scheme of at least two letters: `C://a` is a drive, and `\\\\host\\share\\x://a` a network share.
fn has_scheme(raw: &str) -> bool {
  raw.split_once("://").is_some_and(|(scheme, _)| {
    scheme.len() >= 2
      && scheme.starts_with(|first: char| first.is_ascii_alphabetic())
      && scheme
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
  })
}

/// Source of a track that Riff would open as a file: `path`, `filePath` or a `file:` URL. True if
/// it is not a local disk file (network share, device, malformed `file:` URL).
fn refused_source(raw: &str, plain_is_path: bool) -> bool {
  if raw
    .get(..5)
    .is_some_and(|head| head.eq_ignore_ascii_case("file:"))
  {
    return Url::parse(raw)
      .ok()
      .filter(|parsed| parsed.host_str().is_none_or(str::is_empty))
      .and_then(|parsed| parsed.to_file_path().ok())
      .is_none_or(|path| !local_image_path(&path));
  }
  if has_scheme(raw) {
    return false;
  }
  let path = std::path::Path::new(raw);
  // A schemeless `url` is opened as a path too: only a relative one (a service link without its
  // scheme) stays harmless. `/\host` and `\??\UNC` have a root but no disk prefix.
  let anchored = path.has_root()
    || matches!(
      path.components().next(),
      Some(std::path::Component::Prefix(_))
    );
  (plain_is_path || anchored) && !local_image_path(path)
}

fn has_refused_source(item: &serde_json::Map<String, Value>) -> bool {
  let text = |key: &str| {
    item
      .get(key)
      .and_then(Value::as_str)
      .filter(|value| !value.is_empty())
  };
  text("path").is_some_and(|raw| refused_source(raw, true))
    || text("filePath").is_some_and(|raw| refused_source(raw, true))
    || text("url").is_some_and(|raw| refused_source(raw, false))
}

/// Removes, anywhere in an imported JSON value, every object that names a source outside the
/// local disks (see [`refused_source`]): playback and the startup check would open it.
pub fn confine_tracks(value: &mut Value) {
  match value {
    Value::Object(map) => {
      map.retain(|_, item| !item.as_object().is_some_and(has_refused_source));
      map.values_mut().for_each(confine_tracks);
    }
    Value::Array(items) => {
      items.retain(|item| !item.as_object().is_some_and(has_refused_source));
      items.iter_mut().for_each(confine_tracks);
    }
    _ => {}
  }
}

/// Thumbnail given to the download: a web URL or a file on a local disk, else empty.
#[must_use]
pub fn download_thumbnail(url: &str) -> String {
  let lower = url.to_ascii_lowercase();
  if lower.starts_with("http://") || lower.starts_with("https://") {
    return url.to_string();
  }
  match origin_of(url) {
    Some(ImageOrigin::File(path)) => path.to_string_lossy().into_owned(),
    _ => String::new(),
  }
}

/// Reads a cover file picked by the user: local disk only, at most [`IMAGE_FILE_MAX_BYTES`].
///
/// # Errors
/// Path outside the local disks, file too big or read failed.
pub fn read_cover_file(path: &std::path::Path) -> Result<Vec<u8>, String> {
  if !local_image_path(path) {
    return Err("cover file outside the local disks".to_string());
  }
  read_capped(path, IMAGE_FILE_MAX_BYTES).map_err(|err| err.to_string())
}

/// Reads a file of at most `max` bytes: bigger, or grown while reading, is an error.
///
/// # Errors
/// Read failed or file over `max`.
pub fn read_capped(path: &std::path::Path, max: u64) -> std::io::Result<Vec<u8>> {
  use std::io::Read;
  let too_big = || std::io::Error::other("file over the size limit");
  let file = std::fs::File::open(path)?;
  if file.metadata()?.len() > max {
    return Err(too_big());
  }
  let mut bytes = Vec::new();
  file.take(max + 1).read_to_end(&mut bytes)?;
  if bytes.len() as u64 > max {
    return Err(too_big());
  }
  Ok(bytes)
}

/// Reads a cover's bytes.
///
/// # Errors
/// Read failed.
pub async fn fetch_bytes(backend: &Arc<Backend>, url: &str) -> Result<Vec<u8>, String> {
  // Kept with a saved track: the same bytes, without the network.
  if let Some(bytes) = crate::offline::stored_cover(url).await {
    return Ok(bytes);
  }
  match origin_of(url).ok_or_else(|| format!("pochette non prise en charge : {url}"))? {
    ImageOrigin::Core(local) => {
      let reply = backend
        .resolve_url(&local)
        .await
        .map_err(|err| err.to_string())?;
      Backend::reply_bytes(reply)
        .await
        .map(|bytes| bytes.to_vec())
        .map_err(|err| err.to_string())
    }
    ImageOrigin::File(path) => {
      tokio::task::spawn_blocking(move || read_capped(&path, IMAGE_FILE_MAX_BYTES))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
    }
  }
}

/// Addresses to try for a cover, best first. The address a track came with may only be worth a row: 120 pixels wide in
/// the lists of a YouTube account.
fn addresses(key: &ImageKey) -> Vec<String> {
  let given = || vec![key.url.clone()];
  let mut urls = match key.size {
    SIZE_ROW | SIZE_TILE | SIZE_BANNER => return given(),
    // A grid of videos is sharp enough with the image that is always there.
    SIZE_GRID if key.url.contains("ytimg.com/") => return given(),
    SIZE_GRID | SIZE_CARD => card_candidates(&key.url, key.size),
    _ => cover_candidates(&key.url),
  };
  // The only one kept with a saved track.
  if !urls.contains(&key.url) {
    urls.push(key.url.clone());
  }
  urls
}

/// Loads and decodes a cover, asked at the best size its server has for this key, then at the next ones.
///
/// # Errors
/// Reading or decoding failed.
pub async fn load(backend: Arc<Backend>, key: ImageKey) -> Result<Decoded, String> {
  first_readable(addresses(&key), key.size, |url| {
    let backend = Arc::clone(&backend);
    async move { fetch_bytes(&backend, &url).await }
  })
  .await
}

/// Same as [`load`], with the compressed cover when it has one.
///
/// # Errors
/// Same as [`load`].
pub async fn load_packed(
  backend: Arc<Backend>,
  key: ImageKey,
) -> Result<(Decoded, Option<Vec<u8>>), String> {
  let size = key.size;
  let decoded = load(backend, key).await?;
  tokio::task::spawn_blocking(move || {
    let jpeg = pack(&decoded, size);
    (decoded, jpeg)
  })
  .await
  .map_err(|err| err.to_string())
}

/// Smaller than this, what YouTube sends in place of a size it does not have (120 x 90).
const LEAST_FULL: u32 = 100;

/// The first of `urls` that arrives and decodes at `size`, else the last error.
async fn first_readable<Bytes>(
  urls: Vec<String>,
  size: u32,
  fetch: impl Fn(String) -> Bytes,
) -> Result<Decoded, String>
where
  Bytes: Future<Output = Result<Vec<u8>, String>>,
{
  let mut last = Err("no address for this cover".to_string());
  let count = urls.len();
  for (rank, url) in urls.into_iter().enumerate() {
    last = match fetch(url).await {
      Ok(bytes) => tokio::task::spawn_blocking(move || decode(&bytes, size))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string()),
      Err(reason) => Err(reason),
    };
    let is_last = rank + 1 == count;
    match &last {
      Ok(found) if is_last || found.height >= LEAST_FULL => break,
      _ => {}
    }
  }
  last
}

#[cfg(test)]
mod tests {
  use super::*;

  fn decoded(width: u32, height: u32) -> Decoded {
    Decoded {
      width,
      height,
      rgba: vec![0; (width * height * 4) as usize],
    }
  }

  fn key(name: &str) -> ImageKey {
    ImageKey::new(name, SIZE_ROW)
  }

  #[test]
  fn two_hundred_cards_load_only_the_prefix_that_fits_the_budget_once() {
    let mut cache = ImageCache::default();
    let wanted: Vec<ImageKey> = (0..200)
      .map(|index| ImageKey::new(&format!("{index}"), SIZE_CARD))
      .collect();
    let estimate = (SIZE_CARD * SIZE_CARD * 4) as usize;
    let prefix = BUDGET_BYTES / estimate;
    let mut started = 0;
    for _ in 0..40 {
      for key in cache.request(&wanted, Instant::now()) {
        started += 1;
        cache.insert(key, decoded(SIZE_CARD, SIZE_CARD));
      }
      assert!(cache.total_bytes() <= BUDGET_BYTES);
    }
    assert_eq!(started, prefix);
    assert!(cache.get(&wanted[prefix - 1]).is_some());
    assert!(cache.get(&wanted[prefix]).is_none());
  }

  #[test]
  fn the_first_key_is_always_requested_even_above_the_budget() {
    let mut cache = ImageCache::with_budget(10);
    let wanted = [key("a"), key("b")];
    assert_eq!(cache.request(&wanted, Instant::now()), [key("a")]);
  }

  #[test]
  fn a_key_outside_the_prefix_is_not_refreshed_and_gets_evicted() {
    let mut cache = ImageCache::with_budget(130);
    cache.insert(key("a"), decoded(4, 4));
    cache.insert(key("b"), decoded(4, 4));
    assert!(
      cache
        .request(&[key("a"), key("c"), key("b")], Instant::now())
        .is_empty()
    );
    cache.insert(key("d"), decoded(4, 4));
    assert!(cache.get(&key("a")).is_some());
    assert!(cache.get(&key("b")).is_none());
    assert!(cache.get(&key("d")).is_some());
  }

  #[test]
  fn the_budget_of_the_decision_is_64_mib() {
    assert_eq!(BUDGET_BYTES, 67_108_864);
  }

  #[test]
  fn the_cache_never_exceeds_64_mib_by_evicting_the_oldest() {
    let mut cache = ImageCache::default();
    let side = 1024;
    let each = (side * side * 4) as usize;
    let count = BUDGET_BYTES / each + 10;
    for index in 0..count {
      cache.insert(key(&format!("{index}")), decoded(side, side));
      assert!(cache.total_bytes() <= BUDGET_BYTES);
    }
    assert!(cache.get(&key("0")).is_none());
    assert!(cache.get(&key(&format!("{}", count - 1))).is_some());
  }

  #[test]
  fn what_the_screen_no_longer_asks_for_is_bounded_apart() {
    let mut cache = ImageCache::default();
    let side = 512;
    let page = |name: &str| -> Vec<ImageKey> {
      (0..24)
        .map(|index| key(&format!("{name}{index}")))
        .collect()
    };
    let show = |cache: &mut ImageCache, keys: &[ImageKey]| {
      cache.request(keys, Instant::now());
      for key in keys {
        cache.insert(key.clone(), decoded(side, side));
      }
      cache.request(keys, Instant::now());
    };
    let held = |cache: &ImageCache, keys: &[ImageKey]| {
      keys.iter().filter(|key| cache.get(key).is_some()).count()
    };
    let (first, second) = (page("first"), page("second"));
    show(&mut cache, &first);
    assert_eq!(held(&cache, &first), 24, "24 MiB on screen, all kept");
    show(&mut cache, &second);
    assert_eq!(held(&cache, &second), 24);
    assert_eq!(held(&cache, &first), 16, "16 MiB of the page before");
    cache.request(&[], Instant::now());
    assert!(cache.total_bytes() <= OFF_SCREEN_BYTES);
    assert_eq!(held(&cache, &second), 16, "the oldest page goes first");
  }

  #[test]
  fn a_recently_requested_image_survives_eviction() {
    let mut cache = ImageCache::with_budget(130);
    cache.insert(key("a"), decoded(4, 4));
    cache.insert(key("b"), decoded(4, 4));
    cache.request(&[key("a")], Instant::now());
    cache.insert(key("c"), decoded(4, 4));
    assert!(cache.get(&key("a")).is_some());
    assert!(cache.get(&key("b")).is_none());
    assert_eq!(cache.total_bytes(), 128);
  }

  #[test]
  fn releasing_a_size_frees_only_the_unwanted_images_of_that_size() {
    let mut cache = ImageCache::default();
    let large = |name: &str| ImageKey::new(name, SIZE_HERO);
    cache.insert(large("a"), decoded(4, 4));
    cache.insert(large("b"), decoded(4, 4));
    cache.insert(key("a"), decoded(4, 4));
    cache.release_size(SIZE_HERO, &[large("b")]);
    assert!(cache.get(&large("a")).is_none());
    assert!(cache.get(&large("b")).is_some());
    assert!(cache.get(&key("a")).is_some(), "other sizes are kept");
    assert_eq!(cache.total_bytes(), 128);
  }

  #[test]
  fn an_image_larger_than_the_budget_is_still_shown() {
    let mut cache = ImageCache::with_budget(10);
    cache.insert(key("a"), decoded(4, 4));
    assert!(cache.get(&key("a")).is_some());
  }

  #[test]
  fn replacing_an_image_keeps_the_count_right() {
    let mut cache = ImageCache::default();
    cache.insert(key("a"), decoded(4, 4));
    cache.insert(key("a"), decoded(2, 2));
    assert_eq!(cache.total_bytes(), 16);
  }

  #[test]
  fn requests_are_limited_and_not_repeated() {
    let mut cache = ImageCache::default();
    let wanted: Vec<ImageKey> = (0..10).map(|index| key(&format!("{index}"))).collect();
    let first = cache.request(&wanted, Instant::now());
    assert_eq!(first.len(), MAX_IN_FLIGHT);
    assert_eq!(first[0], wanted[0]);
    assert!(cache.request(&wanted, Instant::now()).is_empty());
    cache.insert(first[0].clone(), decoded(1, 1));
    assert_eq!(
      cache.request(&wanted, Instant::now()),
      [wanted[MAX_IN_FLIGHT].clone()]
    );
  }

  #[test]
  fn a_failed_image_waits_longer_each_time_up_to_10_min() {
    let mut cache = ImageCache::default();
    let wanted = [key("a")];
    let t0 = Instant::now();
    let at = |seconds| t0 + Duration::from_secs(seconds);
    assert_eq!(cache.request(&wanted, t0).len(), 1);
    let mut start = 0;
    for wait in [5, 30, 120, 600, 600] {
      cache.failed(key("a"), at(start));
      assert!(cache.request(&wanted, at(start + wait - 1)).is_empty());
      assert_eq!(cache.request(&wanted, at(start + wait)).len(), 1);
      start += wait;
    }
  }

  /// Without it, a page left alone after a lost connection would stay without covers.
  #[test]
  fn a_failure_gives_one_wake_for_the_next_try() {
    let mut cache = ImageCache::default();
    let t0 = Instant::now();
    let seconds = Duration::from_secs;
    assert_eq!(cache.retry_in(t0), None);
    cache.failed(key("a"), t0);
    assert_eq!(cache.retry_in(t0), Some(seconds(5)));
    cache.failed(key("b"), t0 + seconds(1));
    assert_eq!(cache.retry_in(t0 + seconds(1)), None, "one wake at a time");
    // At the first wake "a" fails again, "b" is still to come.
    cache.failed(key("a"), t0 + seconds(5));
    assert_eq!(cache.retry_in(t0 + seconds(5)), Some(seconds(1)));
    cache.insert(key("b"), decoded(1, 1));
    assert_eq!(cache.retry_in(t0 + seconds(6)), Some(seconds(29)));
  }

  #[test]
  fn the_addresses_follow_the_size_and_end_with_the_one_of_the_track() {
    let small = "https://lh3.googleusercontent.com/x=w120-h120-l90-rj";
    let google = |size: u32| {
      let best = format!("https://lh3.googleusercontent.com/x=w{size}-h{size}-l90-rj");
      vec![best, small.to_string()]
    };
    let of = |url: &str, size: u32| addresses(&ImageKey::new(url, size));
    for size in [SIZE_ROW, SIZE_TILE, SIZE_BANNER] {
      assert_eq!(of(small, size), [small], "{size}");
    }
    assert_eq!(of(small, SIZE_GRID), google(544));
    assert_eq!(of(small, SIZE_CARD), google(544));
    assert_eq!(of(small, SIZE_HERO), google(1400));
    assert_eq!(of(small, 720), google(1400));
    let video = "https://i.ytimg.com/vi/x/hqdefault.jpg?sqp=a&rs=b";
    assert_eq!(of(video, SIZE_GRID), [video]);
    for size in [SIZE_CARD, SIZE_HERO, 720] {
      let urls = of(video, size);
      assert_eq!(urls.last().map(String::as_str), Some(video), "{size}");
      assert!(urls[0].contains("default.jpg") && urls.len() > 2, "{size}");
    }
  }

  #[test]
  fn a_retry_never_starts_while_the_image_is_in_flight() {
    let mut cache = ImageCache::default();
    let wanted = [key("a")];
    let t0 = Instant::now();
    cache.request(&wanted, t0);
    cache.failed(key("a"), t0);
    let later = t0 + Duration::from_secs(31);
    assert_eq!(cache.request(&wanted, later).len(), 1);
    assert!(cache.request(&wanted, later).is_empty());
  }

  #[test]
  fn a_loaded_image_forgets_its_failures() {
    let mut cache = ImageCache::default();
    let wanted = [key("a")];
    let t0 = Instant::now();
    cache.request(&wanted, t0);
    cache.failed(key("a"), t0);
    cache.insert(key("a"), decoded(1, 1));
    assert!(cache.failed.is_empty());
  }

  #[test]
  fn clearing_failures_allows_an_immediate_retry() {
    let mut cache = ImageCache::default();
    let wanted = [key("a")];
    let t0 = Instant::now();
    cache.request(&wanted, t0);
    cache.failed(key("a"), t0);
    assert!(cache.request(&wanted, t0).is_empty());
    cache.clear_failures();
    assert_eq!(cache.request(&wanted, t0).len(), 1);
    // The count restarts: the next failure waits 5 s again.
    cache.failed(key("a"), t0);
    assert_eq!(cache.request(&wanted, t0 + Duration::from_secs(5)).len(), 1);
  }

  #[test]
  fn decoding_is_bounded_by_the_display_size() {
    let mut png = Vec::new();
    image::RgbaImage::new(400, 200)
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    // Wider than 16:9: never cut to a square.
    let small = decode(&png, SIZE_ROW).unwrap();
    assert_eq!((small.width, small.height), (96, 48));
    assert_eq!(small.rgba.len(), 96 * 48 * 4);
    let kept = decode(&png, SIZE_HERO).unwrap();
    assert_eq!((kept.width, kept.height), (400, 200));
    assert!(decode(b"not an image", SIZE_ROW).is_err());
  }

  /// The square cut from a video picture keeps every pixel its place in a list or on a card needs.
  #[test]
  fn a_video_picture_is_shrunk_by_its_height_and_a_large_cover_is_its_square() {
    let jpeg = padded((1280, 720), (0, 0, 1280, 720));
    let of = |size| {
      let decoded = decode(&jpeg, size).unwrap();
      assert_eq!(
        decoded.rgba.len(),
        (decoded.width * decoded.height * 4) as usize
      );
      (decoded.width, decoded.height)
    };
    assert_eq!(of(SIZE_ROW), (96, 96));
    assert_eq!(of(SIZE_TILE), (160, 160));
    assert_eq!(of(SIZE_GRID), (300, 300));
    assert_eq!(of(SIZE_CARD), (569, 320), "the backgrounds see all of it");
    assert_eq!(of(480), (480, 480));
    assert_eq!(of(720), (720, 720));
    assert_eq!(of(1200), (720, 720), "never enlarged");
    let square = padded((1400, 1400), (0, 0, 1400, 1400));
    let large = decode(&square, 1200).unwrap();
    assert_eq!((large.width, large.height), (1200, 1200));
  }

  #[test]
  fn a_packed_cover_looks_the_same_and_a_transparent_one_stays_whole() {
    let side = SIZE_GRID;
    // Slow colors, a hard edge and fine lines: what a cover is made of.
    let picture = image::RgbaImage::from_fn(side, side, |x, y| {
      let line = if y % 16 == 0 { 40 } else { 0 };
      if x < side / 2 {
        image::Rgba([(x / 2) as u8, (y / 2) as u8, 90 + line, 255])
      } else {
        image::Rgba([220 - line, 60, (y / 2) as u8, 255])
      }
    });
    let mut decoded = Decoded {
      width: side,
      height: side,
      rgba: picture.into_raw(),
    };
    let jpeg = pack(&decoded, side).expect("opaque");
    assert!(jpeg.len() * 8 < decoded.rgba.len(), "{} bytes", jpeg.len());
    let back = image::load_from_memory(&jpeg).unwrap().into_rgba8();
    let error: f64 = back
      .iter()
      .zip(&decoded.rgba)
      .map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2))
      .sum::<f64>()
      / decoded.rgba.len() as f64;
    let psnr = 10.0 * (255.0f64.powi(2) / error).log10();
    assert!(psnr > 40.0, "{psnr} dB");
    assert!(
      pack(&decoded, SIZE_CARD).is_none(),
      "the backgrounds read it"
    );
    decoded.rgba[3] = 0;
    assert!(pack(&decoded, side).is_none());
  }

  #[test]
  fn a_card_falls_back_on_a_cover_of_another_size() {
    let mut cache = ImageCache::default();
    assert_eq!((card_size(75.0), card_size(180.0)), (SIZE_TILE, SIZE_GRID));
    let id = |cache: &ImageCache, side| cache.card("a", side).map(Handle::id);
    assert_eq!(id(&cache, 75.0), None);
    cache.insert(ImageKey::new("a", SIZE_CARD), decoded(4, 4));
    let shown = id(&cache, 75.0);
    assert!(shown.is_some());
    cache.insert(ImageKey::new("a", SIZE_TILE), decoded(4, 4));
    assert_ne!(id(&cache, 75.0), shown, "its own size first");
    assert_eq!(id(&cache, 180.0), shown, "the larger one for a card");
  }

  #[test]
  fn the_large_size_covers_the_pixels_drawn() {
    for (side, size) in [(200.0, 480), (480.0, 480), (680.5, 720), (1900.0, 1200)] {
      assert_eq!(full_size(side), size, "{side}");
    }
  }

  /// `maxresdefault.jpg` does not exist for every video: the next size is taken, down to the one the track came with.
  #[test]
  fn a_missing_large_cover_falls_back_on_the_next_one() {
    use std::sync::Mutex;
    let urls = cover_candidates("https://i.ytimg.com/vi/x/hqdefault.jpg");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let load = |found: Vec<(&'static str, (u32, u32))>| {
      let asked = Mutex::new(Vec::new());
      let result = runtime.block_on(first_readable(urls.clone(), 720, |url: String| {
        let name = url.rsplit('/').next().unwrap_or_default().to_string();
        let reply = found
          .iter()
          .find(|(known, _)| *known == name)
          .map(|&(_, size)| padded(size, (0, 0, size.0, size.1)));
        asked.lock().unwrap().push(name);
        std::future::ready(reply.ok_or_else(|| "404".to_string()))
      }));
      (
        result.map(|cover| cover.height),
        asked.into_inner().unwrap(),
      )
    };
    let (max, sd, hq) = ("maxresdefault.jpg", "sddefault.jpg", "hqdefault.jpg");
    let picture = (480, 270);
    assert_eq!(
      load(vec![(max, (1280, 720)), (hq, picture)]),
      (Ok(720), vec![max.to_string()]),
      "the best one ends the search"
    );
    let all = [max, sd, hq].map(str::to_string).to_vec();
    assert_eq!(load(vec![(hq, picture)]), (Ok(270), all.clone()));
    // The grey picture sent with some errors is no cover.
    assert_eq!(
      load(vec![(max, (120, 90)), (hq, picture)]),
      (Ok(270), all.clone())
    );
    assert_eq!(load(Vec::new()), (Err("404".to_string()), all));
  }

  /// A cover of `size` whose picture fills only `inner` (x, y, width, height), black around it.
  fn padded(size: (u32, u32), inner: (u32, u32, u32, u32)) -> Vec<u8> {
    let (x, y, width, height) = inner;
    let image = image::RgbImage::from_fn(size.0, size.1, |px, py| {
      let inside = (x..x + width).contains(&px) && (y..y + height).contains(&py);
      image::Rgb(if inside { [200, 90, 40] } else { [0, 0, 0] })
    });
    let mut jpeg = Vec::new();
    image::DynamicImage::ImageRgb8(image)
      .write_to(
        &mut std::io::Cursor::new(&mut jpeg),
        image::ImageFormat::Jpeg,
      )
      .unwrap();
    jpeg
  }

  #[test]
  fn the_black_bars_of_youtube_thumbnails_are_cut() {
    let size = |bytes: &[u8]| {
      let image = read_image(bytes).unwrap();
      (image.width(), image.height())
    };
    // `hqdefault.jpg`, `sddefault.jpg`, then a square cover inside each of the two shapes.
    assert_eq!(size(&padded((480, 360), (0, 45, 480, 270))), (480, 270));
    assert_eq!(size(&padded((640, 480), (0, 60, 640, 360))), (640, 360));
    let (width, height) = size(&padded((480, 360), (105, 45, 270, 270)));
    assert!((262..=274).contains(&width) && height == 270, "{width}");
    let (width, _) = size(&padded((1280, 720), (280, 0, 720, 720)));
    assert!((712..=728).contains(&width), "{width}");
  }

  #[test]
  fn a_cover_without_youtube_bars_is_kept_whole() {
    let size = |bytes: &[u8]| {
      let image = read_image(bytes).unwrap();
      (image.width(), image.height())
    };
    // Square, even black on every side; 4:3 without bands; 16:9 black on one side only; all black.
    for (whole, inner) in [
      ((544, 544), (0, 0, 544, 544)),
      ((544, 544), (0, 68, 544, 408)),
      ((544, 544), (100, 0, 344, 544)),
      ((480, 360), (0, 0, 480, 360)),
      ((480, 360), (0, 45, 480, 315)),
      ((1280, 720), (280, 0, 1000, 720)),
      ((1280, 720), (0, 0, 0, 0)),
    ] {
      assert_eq!(size(&padded(whole, inner)), whole, "{inner:?}");
    }
  }

  #[test]
  fn each_kind_of_cover_has_its_origin() {
    assert_eq!(
      origin_of("https://a.b/c.jpg?x=1"),
      Some(ImageOrigin::Core(
        "riff://local/api/image-proxy?url=https%3A%2F%2Fa.b%2Fc.jpg%3Fx%3D1".to_string()
      ))
    );
    assert_eq!(
      origin_of("http://127.0.0.1:38472/api/local-thumbnail?p=1"),
      Some(ImageOrigin::Core(
        "riff://local/api/local-thumbnail?p=1".to_string()
      ))
    );
    // `to_file_path` depends on the OS: a drive path only makes sense on Windows.
    let (file_url, file_path) = if cfg!(windows) {
      ("file:///D:/a.png", "D:\\a.png")
    } else {
      ("file:///a.png", "/a.png")
    };
    assert_eq!(
      origin_of(file_url),
      Some(ImageOrigin::File(file_path.into()))
    );
    assert_eq!(
      origin_of(file_path),
      Some(ImageOrigin::File(file_path.into()))
    );
    assert_eq!(origin_of("data:image/png;base64,AAAA"), None);
    assert_eq!(origin_of(""), None);
  }

  #[test]
  fn a_local_url_reaches_only_the_image_routes() {
    for url in [
      "http://127.0.0.1:1/api/spotify-logout",
      "riff://local/api/tools-install",
      "http://localhost:9/api/audio-proxy?url=https%3A%2F%2Fgithub.com%2Fx",
      "riff://local.evil/api/brand-icon?name=json",
    ] {
      assert_eq!(origin_of(url), None, "{url}");
    }
    assert_eq!(
      origin_of("riff://local/api/brand-icon?name=json"),
      Some(ImageOrigin::Core(
        "riff://local/api/brand-icon?name=json".to_string()
      ))
    );
  }

  #[test]
  fn unc_device_and_remote_file_paths_are_refused() {
    for url in ["file://hote/a.png", "a.png"] {
      assert_eq!(origin_of(url), None, "{url}");
    }
    if cfg!(windows) {
      for url in [
        "\\\\hote\\s\\a.jpg",
        "//hote/s/a.jpg",
        "\\\\?\\UNC\\hote\\s\\a.jpg",
        "\\\\.\\pipe\\x",
        "\\\\?\\GLOBALROOT\\x",
        "C:a.png",
      ] {
        assert_eq!(origin_of(url), None, "{url}");
      }
      for path in ["\\\\?\\C:\\a.png", "Z:\\a.png"] {
        assert_eq!(
          origin_of(path),
          Some(ImageOrigin::File(path.into())),
          "{path}"
        );
      }
    }
  }

  #[test]
  fn reading_a_local_cover_stops_at_the_cap() {
    let dir = crate::test_temp::TempDir::new("cover-cap");
    let path = dir.join("big.jpg");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(IMAGE_FILE_MAX_BYTES + 1).unwrap();
    drop(file);
    assert!(read_capped(&path, IMAGE_FILE_MAX_BYTES).is_err());
    let small = dir.join("small.jpg");
    std::fs::write(&small, b"abc").unwrap();
    assert_eq!(read_capped(&small, IMAGE_FILE_MAX_BYTES).unwrap(), b"abc");
    assert!(read_capped(&small, 2).is_err());
  }

  #[test]
  fn peer_covers_keep_only_listed_cdns() {
    for url in [
      "https://attaquant.example/x.jpg?d=1",
      "https://u@i.ytimg.com/x",
      "https://i.ytimg.com:8443/x",
      "riff://local/api/local-thumbnail?id=a",
      "C:\\a.jpg",
      "https://127.0.0.1/x.jpg",
      "https://i.ytimg.com/\u{7}x",
    ] {
      assert_eq!(peer_cover(url), None, "{url}");
    }
    let long = format!("https://i.ytimg.com/{}", "a".repeat(2100));
    assert_eq!(peer_cover(&long), None);
    let kept = "https://i.ytimg.com/vi/x/hqdefault.jpg";
    assert_eq!(peer_cover(kept).as_deref(), Some(kept));
  }

  #[test]
  fn imported_covers_keep_cdns_and_own_cover_folders() {
    let thumbnails = riff_core::paths::thumbnails_dir();
    let escaping = Url::from_file_path(thumbnails.join("..").join("user-data.json"))
      .map(|url| url.to_string())
      .unwrap_or_default();
    for url in [
      "riff://local/api/image-proxy?url=https%3A%2F%2Fevil",
      "http://127.0.0.1:1/api/spotify-logout",
      "D:\\Pictures\\a.jpg",
      "https://attaquant.example/b.png",
      escaping.as_str(),
    ] {
      assert_eq!(imported_cover(url), None, "{url}");
    }
    let own = Url::from_file_path(riff_core::paths::local_covers_dir().join("abc.jpg"))
      .unwrap()
      .to_string();
    for url in [
      own.as_str(),
      "riff://local/api/local-thumbnail?id=a",
      "riff://local/api/brand-icon?name=json",
      "https://i.ytimg.com/vi/x/hqdefault.jpg",
    ] {
      assert_eq!(imported_cover(url).as_deref(), Some(url), "{url}");
    }
  }

  #[test]
  fn confine_media_walks_nested_values() {
    let mut value = serde_json::json!({
      "name": "https://attaquant.example/not-media",
      "thumbnail": "https://attaquant.example/a.jpg",
      "mix": [{
        "tracks": [{
          "thumb": "http://127.0.0.1:1/api/spotify-logout",
          "title": "T",
          "avatar": "\\\\hote\\a.png",
          "cover": "https://i.ytimg.com/vi/x/hqdefault.jpg"
        }]
      }]
    });
    confine_media(&mut value, peer_cover);
    assert_eq!(
      value,
      serde_json::json!({
        "name": "https://attaquant.example/not-media",
        "mix": [{
          "tracks": [{
            "title": "T",
            "cover": "https://i.ytimg.com/vi/x/hqdefault.jpg"
          }]
        }]
      })
    );
  }

  #[test]
  fn imported_covers_refuse_a_local_url_with_userinfo_and_unknown_brands() {
    for url in [
      "http://localhost:1@attaquant.example/api/brand-icon?name=json",
      "http://127.0.0.1:1@attaquant.example/api/local-thumbnail?id=a",
      "riff://local/api/brand-icon?name=attaquant",
      "riff://local/api/brand-icon",
    ] {
      assert_eq!(imported_cover(url), None, "{url}");
    }
    // The legacy form is stored as the local `riff://` URL.
    assert_eq!(
      imported_cover("http://127.0.0.1:5/api/brand-icon?name=Spotify").as_deref(),
      Some("riff://local/api/brand-icon?name=Spotify")
    );
  }

  #[test]
  fn peer_covers_and_service_urls_come_back_normalized() {
    assert_eq!(
      peer_cover("https://i.ytimg.com\\@evil.example/x").as_deref(),
      Some("https://i.ytimg.com/@evil.example/x")
    );
    assert_eq!(
      service_url("https://www.youtube.com\\@evil.example/x").as_deref(),
      Some("https://www.youtube.com/@evil.example/x")
    );
    assert_eq!(service_url("https://evil.example/x"), None);
  }

  #[test]
  fn a_download_thumbnail_is_a_web_url_or_a_local_disk_file() {
    let disk = if cfg!(windows) {
      "D:\\Pictures\\a.jpg"
    } else {
      "/pictures/a.jpg"
    };
    assert_eq!(download_thumbnail(disk), disk);
    for url in ["https://i.ytimg.com/a.jpg", "http://example.com/a.jpg"] {
      assert_eq!(download_thumbnail(url), url);
    }
    for url in [
      "\\\\hote\\s\\a.jpg",
      "\\\\?\\UNC\\hote\\s\\a.jpg",
      "file://hote/a.png",
      "riff://local/api/spotify-logout",
      "a.png",
      "",
    ] {
      if cfg!(windows) || !url.starts_with('\\') {
        assert_eq!(download_thumbnail(url), "", "{url}");
      }
    }
  }

  #[test]
  fn a_cover_file_read_refuses_network_paths_and_big_files() {
    let dir = crate::test_temp::TempDir::new("cover-read");
    let small = dir.join("a.jpg");
    std::fs::write(&small, b"abc").unwrap();
    assert_eq!(read_cover_file(&small).unwrap(), b"abc");
    assert!(read_cover_file(std::path::Path::new("relative.jpg")).is_err());
    if cfg!(windows) {
      assert!(read_cover_file(std::path::Path::new("\\\\hote\\s\\a.jpg")).is_err());
    }
  }

  #[test]
  fn confine_tracks_removes_tracks_whose_source_is_not_a_local_disk_file() {
    let disk = if cfg!(windows) {
      "C:\\Music\\a.mp3"
    } else {
      "/music/a.mp3"
    };
    let mut hostile = vec![
      serde_json::json!({ "id": "1", "path": "\\\\hote\\s\\a.mp3" }),
      serde_json::json!({ "id": "2", "filePath": "\\\\hote\\s\\a.mp3" }),
      serde_json::json!({ "id": "3", "url": "file://hote/s/b.mp3" }),
      serde_json::json!({ "id": "4", "path": "\\\\?\\UNC\\hote\\s\\a.mp3" }),
      serde_json::json!({ "id": "5", "url": "\\\\hote\\s\\a.mp3" }),
      serde_json::json!({ "id": "6", "path": "//hote/s/a.mp3" }),
      serde_json::json!({ "id": "7", "url": "/\\hote\\s\\a.mp3" }),
      serde_json::json!({ "id": "8", "url": "\\/hote/s/a.mp3" }),
      serde_json::json!({ "id": "9", "url": "\\??\\UNC\\hote\\s\\a.mp3" }),
      serde_json::json!({ "id": "10", "path": "\\\\hote\\s\\x://../a.mp3" }),
      serde_json::json!({ "id": "11", "url": "\\\\hote\\s\\x://../a.mp3" }),
    ];
    if !cfg!(windows) {
      hostile.truncate(3);
    }
    for item in &hostile {
      let mut value = serde_json::json!({
        "playlists": [{ "tracks": [item.clone(), { "id": "ok", "path": disk }] }],
        "nested": { "track": item.clone() },
        "title": "https://example.com/not-a-track"
      });
      confine_tracks(&mut value);
      assert_eq!(
        value,
        serde_json::json!({
          "playlists": [{ "tracks": [{ "id": "ok", "path": disk }] }],
          "nested": {},
          "title": "https://example.com/not-a-track"
        }),
        "{item}"
      );
    }
    let mut services = serde_json::json!([
      { "id": "s", "url": "https://soundcloud.com/a/b" },
      { "id": "t", "url": "soundcloud.com/a/b" },
      { "id": "u", "url": "youtu.be/x?next=https://youtu.be/y" }
    ]);
    let before = services.clone();
    confine_tracks(&mut services);
    assert_eq!(services, before);
  }

  #[test]
  fn actively_wanted_keys_never_enter_a_reload_loop() {
    // Keys of size 4 are estimated at 64 bytes: the budget protects the first 10 of 200.
    let mut cache = ImageCache::with_budget(640);
    let wanted: Vec<ImageKey> = (0..200)
      .map(|i| ImageKey::new(&format!("img-{i}"), 4))
      .collect();
    let mut loads = 0;
    loop {
      let batch = cache.request(&wanted, Instant::now());
      if batch.is_empty() {
        break;
      }
      loads += batch.len();
      assert!(loads <= 10, "reload loop detected");
      for k in batch {
        cache.insert(k, decoded(4, 4));
      }
    }
    assert_eq!(loads, 10);
    assert!(cache.request(&wanted, Instant::now()).is_empty());
  }
}
