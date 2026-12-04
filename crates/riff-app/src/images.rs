//! Covers: bounded memory cache, asynchronous loading through the core, decoding at display size.

use crate::backend::{Backend, LOCAL_BASE_URL, local_url};
use iced::widget::image::Handle;
use image::imageops::FilterType;
use riff_core::net::allowlist::is_cover_host;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use url::{Url, form_urlencoded};

/// Memory budget of the cache (decision 5).
pub const BUDGET_BYTES: usize = 64 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 6;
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

/// Cover cache. Eviction removes the least recently requested images.
#[derive(Debug, Clone, Default)]
pub struct ImageCache {
  entries: HashMap<ImageKey, Entry>,
  in_flight: HashSet<ImageKey>,
  failed: HashSet<ImageKey>,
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

  /// Marks visible images as recent and returns those to load, in the requested order.
  pub fn request(&mut self, wanted: &[ImageKey]) -> Vec<ImageKey> {
    self.clock += 1;
    self.wanted_clock = self.clock;
    let mut starts = Vec::new();
    for key in wanted {
      if let Some(entry) = self.entries.get_mut(key) {
        entry.used = self.clock;
      } else if self.in_flight.len() < MAX_IN_FLIGHT
        && !self.in_flight.contains(key)
        && !self.failed.contains(key)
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

  /// An unreadable image is not requested again.
  pub fn failed(&mut self, key: ImageKey) {
    self.in_flight.remove(&key);
    self.failed.insert(key);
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
  let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
  let mut limits = image::Limits::default();
  limits.max_image_width = Some(4096);
  limits.max_image_height = Some(4096);
  limits.max_alloc = Some(64 * 1024 * 1024);
  reader.limits(limits);
  let image = reader.decode()?;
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
  (plain && on_cdn).then(|| url.to_string())
}

/// Track link received from a peer or a plugin: https on a host of the `Service` list.
#[must_use]
pub fn service_url(url: &str) -> Option<String> {
  let parsed = Url::parse(url).ok()?;
  (parsed.scheme() == "https"
    && parsed
      .host_str()
      .is_some_and(riff_core::net::allowlist::is_allowed))
  .then(|| url.to_string())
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

/// Cover coming from an imported file (playlists JSON, account file): the CDNs of
/// [`peer_cover`], Riff's own thumbnail and brand routes, or a file in Riff's cover folders.
#[must_use]
pub fn imported_cover(url: &str) -> Option<String> {
  if let Some(kept) = peer_cover(url) {
    return Some(kept);
  }
  if local_url(url).starts_with(LOCAL_BASE_URL) {
    return local_route(url, &["/api/local-thumbnail", "/api/brand-icon"]).map(|_| url.to_string());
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
    cache.request(&[key("a")]);
    cache.insert(key("c"), decoded(4, 4));
    assert!(cache.get(&key("a")).is_some());
    assert!(cache.get(&key("b")).is_none());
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
    let first = cache.request(&wanted);
    assert_eq!(first.len(), MAX_IN_FLIGHT);
    assert_eq!(first[0], wanted[0]);
    assert!(cache.request(&wanted).is_empty());
    cache.insert(first[0].clone(), decoded(1, 1));
    assert_eq!(cache.request(&wanted), [wanted[MAX_IN_FLIGHT].clone()]);
  }

  #[test]
  fn a_failed_image_is_not_asked_again() {
    let mut cache = ImageCache::default();
    let wanted = [key("a")];
    assert_eq!(cache.request(&wanted).len(), 1);
    cache.failed(key("a"));
    assert!(cache.request(&wanted).is_empty());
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
      origin_of("D:\\a.png"),
      Some(ImageOrigin::File("D:\\a.png".into()))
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
      "http://127.0.0.1:5/api/brand-icon?name=x",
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
  fn actively_wanted_keys_never_enter_a_reload_loop() {
    let mut cache = ImageCache::with_budget(64);
    let wanted: Vec<ImageKey> = (0..200).map(|i| key(&format!("img-{i}"))).collect();
    let mut loads = 0;
    loop {
      let batch = cache.request(&wanted);
      if batch.is_empty() {
        break;
      }
      loads += batch.len();
      assert!(loads <= wanted.len(), "reload loop detected");
      for k in batch {
        cache.insert(k, decoded(4, 4));
      }
    }
    assert_eq!(loads, 200);
    assert!(cache.request(&wanted).is_empty());
  }
}
