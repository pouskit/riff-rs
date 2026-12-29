//! Covers: bounded memory cache, asynchronous loading through the core, decoding at display size.

use crate::backend::{Backend, LOCAL_BASE_URL, local_url};
use iced::widget::image::Handle;
use image::imageops::FilterType;
use riff_core::net::allowlist::is_cover_host;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::{Url, form_urlencoded};

/// Memory budget of the cache (decision 5).
pub const BUDGET_BYTES: usize = 64 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 6;
/// Waits before a failed image is asked again: first, second, then every following failure.
/// The last one matches the core, which keeps a cover host dead for 10 minutes.
const RETRY_DELAYS: [Duration; 3] = [
  Duration::from_secs(30),
  Duration::from_secs(120),
  Duration::from_secs(600),
];
/// Decoding sizes, in pixels: twice the display size to stay sharp on a 200 % screen.
pub const SIZE_ROW: u32 = 96;
pub const SIZE_CARD: u32 = 320;
pub const SIZE_HERO: u32 = 560;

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

#[derive(Debug, Clone)]
struct Entry {
  handle: Handle,
  size: (u32, u32),
  bytes: usize,
  used: u64,
}

#[derive(Debug, Clone, Copy)]
struct Failure {
  at: Instant,
  attempts: usize,
}

impl Failure {
  fn retry_allowed(&self, now: Instant) -> bool {
    let delay = RETRY_DELAYS[self.attempts.saturating_sub(1).min(RETRY_DELAYS.len() - 1)];
    now.saturating_duration_since(self.at) >= delay
  }
}

/// Cover cache. Eviction removes the least recently requested images.
#[derive(Debug, Clone, Default)]
pub struct ImageCache {
  entries: HashMap<ImageKey, Entry>,
  in_flight: HashSet<ImageKey>,
  failed: HashMap<ImageKey, Failure>,
  wanted_clock: u64,
  total: usize,
  clock: u64,
  budget: Option<usize>,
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

  /// Marks wanted images as recent and returns those to load, in the requested order.
  /// Only the longest prefix of `wanted` that fits the budget is kept and loaded.
  /// A failed image is returned again once its delay has passed: there is no timer, only
  /// a later request that still wants it.
  pub fn request(&mut self, wanted: &[ImageKey], now: Instant) -> Vec<ImageKey> {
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
    starts
  }

  /// Keeps a decoded image, then evicts until the budget is met. The most recent image stays.
  pub fn insert(&mut self, key: ImageKey, decoded: Decoded) {
    self.in_flight.remove(&key);
    self.failed.remove(&key);
    self.clock += 1;
    let bytes = decoded.rgba.len();
    let size = (decoded.width, decoded.height);
    let handle = Handle::from_rgba(decoded.width, decoded.height, decoded.rgba);
    if let Some(old) = self.entries.insert(
      key,
      Entry {
        handle,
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

  /// The last try to load `key` failed.
  #[must_use]
  pub fn has_failed(&self, key: &ImageKey) -> bool {
    self.failed.contains_key(key)
  }

  /// Forgets every failure: the next request asks for those images again.
  pub fn clear_failures(&mut self) {
    self.failed.clear();
  }

  fn evict(&mut self) {
    let budget = self.budget.unwrap_or(BUDGET_BYTES);
    let wanted_clock = self.wanted_clock;
    while self.total > budget && self.entries.len() > 1 {
      let oldest = self
        .entries
        .iter()
        .filter(|(_, entry)| wanted_clock == 0 || entry.used < wanted_clock)
        .min_by_key(|(_, entry)| entry.used)
        .map(|(key, _)| key.clone());
      let Some(entry) = oldest.and_then(|key| self.entries.remove(&key)) else {
        return;
      };
      self.total -= entry.bytes;
    }
  }
}

/// Decodes and shrinks to at most `size` pixels. Slow computation: run it off the UI thread.
///
/// # Errors
/// Image illisible.
pub fn decode(bytes: &[u8], size: u32) -> Result<Decoded, image::ImageError> {
  let image = read_image(bytes)?;
  let image = if image.width() > size || image.height() > size {
    image.resize(size, size, FilterType::Triangle)
  } else {
    image
  };
  let rgba = image.into_rgba8();
  Ok(Decoded {
    width: rgba.width(),
    height: rgba.height(),
    rgba: rgba.into_raw(),
  })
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
  reader.decode()
}

fn proxied(url: &str) -> String {
  let query: String = form_urlencoded::Serializer::new(String::new())
    .append_pair("url", url)
    .finish();
  format!("{LOCAL_BASE_URL}/api/image-proxy?{query}")
}

/// A cover shown only if it is already on the disk: nothing is asked for it. Empty for what is not a web address.
#[must_use]
pub fn on_disk(url: &str) -> String {
  if url.starts_with("http://") || url.starts_with("https://") {
    format!("{}&disk=1", proxied(url))
  } else {
    String::new()
  }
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

/// Loads and decodes a cover.
///
/// # Errors
/// Reading or decoding failed.
pub async fn load(backend: Arc<Backend>, key: ImageKey) -> Result<Decoded, String> {
  let bytes = fetch_bytes(&backend, &key.url).await?;
  let size = key.size;
  tokio::task::spawn_blocking(move || decode(&bytes, size))
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| err.to_string())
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
  fn a_failed_image_waits_30_s_then_2_min_then_10_min() {
    let mut cache = ImageCache::default();
    let wanted = [key("a")];
    let t0 = Instant::now();
    let at = |seconds| t0 + Duration::from_secs(seconds);
    assert_eq!(cache.request(&wanted, t0).len(), 1);
    cache.failed(key("a"), t0);
    assert!(cache.request(&wanted, at(29)).is_empty());
    assert_eq!(cache.request(&wanted, at(30)).len(), 1);
    // Second failure: 2 min.
    cache.failed(key("a"), at(30));
    assert!(cache.request(&wanted, at(30 + 119)).is_empty());
    assert_eq!(cache.request(&wanted, at(30 + 120)).len(), 1);
    // Third and later failures: 10 min cap.
    cache.failed(key("a"), at(150));
    assert!(cache.request(&wanted, at(150 + 599)).is_empty());
    assert_eq!(cache.request(&wanted, at(150 + 600)).len(), 1);
    cache.failed(key("a"), at(750));
    assert!(cache.request(&wanted, at(750 + 599)).is_empty());
    assert_eq!(cache.request(&wanted, at(750 + 600)).len(), 1);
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
    // The count restarts: the next failure waits 30 s again.
    cache.failed(key("a"), t0);
    assert_eq!(
      cache.request(&wanted, t0 + Duration::from_secs(30)).len(),
      1
    );
  }

  #[test]
  fn decoding_is_bounded_by_the_display_size() {
    let mut png = Vec::new();
    image::RgbaImage::new(400, 200)
      .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
      .unwrap();
    let small = decode(&png, SIZE_ROW).unwrap();
    assert_eq!((small.width, small.height), (96, 48));
    assert_eq!(small.rgba.len(), 96 * 48 * 4);
    let kept = decode(&png, SIZE_HERO).unwrap();
    assert_eq!((kept.width, kept.height), (400, 200));
    assert!(decode(b"not an image", SIZE_ROW).is_err());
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
