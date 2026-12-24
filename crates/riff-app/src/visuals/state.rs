//! State of the animated layers and of the computed backgrounds.

use super::blur::{BlurKey, BlurRequest, IMMERSIVE_PART, SHADE_PART};
use super::viz::{BarBackground, CoverShape, FREQ_BINS, LiquidWave, TvkBars};
use crate::app::{App, DEFAULT_WINDOW};
use crate::images::{self, Decoded, ImageKey};
use crate::screens::Screen;
use crate::theme::tokens::playlist_detail as hero;
use crate::user_data::Track;
use iced::widget::image::Handle;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// `.cover-bg-layer`: `blur(22px)` in a layer at a quarter of the size then enlarged four times, `inset: -15%`, `saturate(1.3)`.
const COVER_BG_SIGMA_TENTHS: u32 = 880;
const COVER_BG_ZOOM: u32 = 130;
const COVER_BG_SATURATE: u32 = 130;
/// `.banner-image` : `scale(1.06)`.
const BANNER_ZOOM: u32 = 106;
/// Blur of the full-screen lyrics background, in CSS pixels (`riff_tvk_bg_blur`, fixed).
const TVK_BG_BLUR: u32 = 22;
/// A resize only starts the computation again after a visible change.
const WINDOW_BUCKET: u32 = 320;
const ASPECT_BUCKET: f32 = 2.0;

/// Delay after which a visual that does not arrive fades the old one out to nothing: 3 s covers the loading of a slow
/// cover and the blur computation, without keeping the image of another track when the loading fails.
pub const PENDING_LIMIT: Duration = Duration::from_secs(3);

/// Frames presented at startup. Without them, a time-critical thread of the AMD driver (`amdvlk64.dll`) keeps one core at 100 %
/// as long as the UI stays still, at rest as during playback. Measured on an RX 7800 XT: 60 frames stop it one time
/// out of two, 240 frames on 7 launches out of 7, and it then stays stopped (120 s of rest, resize).
pub const DRIVER_WARMUP_FRAMES: u32 = 240;

/// Maximum capacity of the 320x180 immersive background LRU cache (~3.6 MB max).
const IMMERSIVE_CACHE_CAPACITY: usize = 16;

/// Role of a visual that fades when the image changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerRole {
  CoverBackground,
  ImmersiveBackground,
  FullScreenBackground,
  Banner,
  CustomBackground,
  /// `.hero-fx` of the detail pages: `opacity 500ms ease` and `fxFadeIn 500ms ease` (`styles.css:9188-9210`).
  Hero,
}

impl LayerRole {
  /// Duration and `cubic-bezier` curve of the fade, those of Riff:
  /// `.cover-bg-layer` `opacity 700ms ease`, `.tvk-ambient-blob` `600ms ease`, `.right-panel-banner`
  /// `opacity 300ms cubic-bezier(0.2, 0, 0, 1)`. The custom background does not depend on the title: no fade.
  fn fade(self) -> (Duration, [f32; 4]) {
    const EASE: [f32; 4] = [0.25, 0.1, 0.25, 1.0];
    const SMOOTHSTEP: [f32; 4] = [1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0];
    match self {
      Self::CoverBackground => (Duration::from_millis(700), EASE),
      Self::ImmersiveBackground => (Duration::from_millis(1000), SMOOTHSTEP),
      Self::FullScreenBackground => (Duration::from_millis(600), EASE),
      Self::Banner => (Duration::from_millis(300), [0.2, 0.0, 0.0, 1.0]),
      Self::CustomBackground => (Duration::ZERO, EASE),
      Self::Hero => (Duration::from_millis(500), EASE),
    }
  }

  /// Rules that cut the fade: the reduction for everyone (declarations without `!important`); `body.perf` removes the transition of
  /// `.hero-fx` (`styles.css:9211`) and hides `#cover-bg` (`styles.css:8393`).
  fn gate(self) -> crate::motion::Gate {
    match self {
      Self::Hero => crate::motion::Gate::BOTH,
      Self::ImmersiveBackground => crate::motion::Gate::PERF,
      _ => crate::motion::Gate::REDUCED,
    }
  }
}

/// What the role must show at this instant.
#[derive(Debug, Clone)]
pub enum Target {
  /// Role not requested: immediate removal.
  Off,
  /// Requested, with no image to show (track without cover): fade to nothing.
  Empty,
  /// Image requested but not ready yet.
  Pending,
  Ready(Handle),
}

/// Running fade: `from` fades out, `current` appears. `None` on one side: fade to or from nothing.
#[derive(Debug, Clone)]
pub struct LayerFade {
  pub from: Option<Handle>,
  pub started: Instant,
  /// Progress after the curve, from 0 to 1.
  pub progress: f32,
}

/// Visual of a role: the image shown, and at most one previous image during a fade.
#[derive(Debug, Clone, Default)]
pub struct Layer {
  pub current: Option<Handle>,
  pub fade: Option<LayerFade>,
  /// The role has already shown an image: the next one fades in instead of popping up.
  seen: bool,
  /// Since when the expected image has not arrived, while the old one stays displayed.
  pending_since: Option<Instant>,
}

impl Layer {
  /// A fade or a bounded wait still requests frames.
  #[must_use]
  pub fn active(&self) -> bool {
    self.fade.is_some() || self.pending_since.is_some()
  }

  pub fn update(&mut self, role: LayerRole, target: Target, now: Instant) {
    match target {
      Target::Off => *self = Self::default(),
      Target::Pending => {
        if self.current.is_some() {
          let since = *self.pending_since.get_or_insert(now);
          if now.saturating_duration_since(since) >= PENDING_LIMIT {
            self.replace(role, None, now);
          }
        }
      }
      Target::Empty => {
        if self.current.is_some() {
          self.replace(role, None, now);
        }
      }
      Target::Ready(handle) => {
        self.pending_since = None;
        if self.current.as_ref().map(Handle::id) != Some(handle.id()) {
          self.replace(role, Some(handle), now);
        }
      }
    }
    self.advance(role, now);
  }

  fn replace(&mut self, role: LayerRole, next: Option<Handle>, now: Instant) {
    self.pending_since = None;
    let previous = self.current.take();
    // Layer `transition: opacity` (`styles.css:6395`, `8392`): zero duration under the reduction and under `body.perf`.
    let fades = !role.fade().0.is_zero()
      && !role.gate().instant()
      && (previous.is_some()
        || ((self.seen || role == LayerRole::ImmersiveBackground) && next.is_some()));
    self.fade = fades.then(|| LayerFade {
      from: previous,
      started: now,
      progress: 0.0,
    });
    self.seen |= next.is_some();
    self.current = next;
  }

  fn advance(&mut self, role: LayerRole, now: Instant) {
    let Some(fade) = &mut self.fade else {
      return;
    };
    let (duration, curve) = role.fade();
    let elapsed = now.saturating_duration_since(fade.started);
    if elapsed >= duration || role.gate().instant() {
      self.fade = None;
    } else {
      fade.progress = bezier_ease(curve, elapsed.as_secs_f32() / duration.as_secs_f32());
    }
  }
}

/// `cubic-bezier(x1, y1, x2, y2)`: bisection on x, like `custom_bezier` of the lyrics.
pub(crate) fn bezier_ease([x1, y1, x2, y2]: [f32; 4], t: f32) -> f32 {
  if t <= 0.0 {
    return 0.0;
  }
  if t >= 1.0 {
    return 1.0;
  }
  let point = |s: f32, a: f32, b: f32| {
    let inv = 1.0 - s;
    3.0 * inv * inv * s * a + 3.0 * inv * s * s * b + s * s * s
  };
  let (mut low, mut high, mut s) = (0.0_f32, 1.0_f32, t);
  for _ in 0..14 {
    s = f32::midpoint(low, high);
    if point(s, x1, x2) < t {
      low = s;
    } else {
      high = s;
    }
  }
  point(s, y1, y2)
}

/// Opacities of the old image (bottom) and of the new one (top) for an exact cross-fade under the visual's `opacity`
/// `opacity`: `(1 - p) * opacity * old + p * opacity * new + (1 - opacity) * background`.
#[must_use]
pub fn crossfade_opacities(opacity: f32, progress: f32) -> (f32, f32) {
  let top = opacity * progress;
  let rest = 1.0 - top;
  let bottom = if rest <= f32::EPSILON {
    0.0
  } else {
    opacity * (1.0 - progress) / rest
  };
  (bottom, top)
}

/// Animated layers.
#[derive(Debug, Clone)]
pub struct VisualState {
  pub bar: BarBackground,
  pub tvk: TvkBars,
  pub shape: CoverShape,
  pub liquid: LiquidWave,
  pub liquid_points: Vec<(f32, f32)>,
  pub bar_width: f32,
  pub freq: [u8; FREQ_BINS],
  pub last_tick: Option<Instant>,
  /// Instant when the `.bg-mesh-layer` layer appeared: `meshFloat` restarts from zero at each display (an element in `display: none`
  /// has no animation, `styles.css:11750`). `None` while the mesh is hidden.
  pub mesh_started: Option<Instant>,
  /// `lastMeshKey`: the key of the displayed layer (`None`: mesh hidden).
  pub mesh_key: Option<crate::visuals::mesh::MeshKey>,
  pub blurred: HashMap<BlurKey, Handle>,
  pub blur_in_flight: HashSet<BlurKey>,
  pub cover_bg: Layer,
  pub immersive_bg: Layer,
  pub immersive_cache: Vec<(BlurKey, Handle)>,
  /// Background of the full-screen view: the four `.tvk-ambient-blob` orbs, then the vignette ([`super::blur::SHADE_PART`]).
  pub tvk_orbs: [Layer; 5],
  pub banner: Layer,
  pub custom_bg: Layer,
  /// Blurred halo of the cover of a detail page (`.hero-fx`).
  pub hero_bg: Layer,
  /// Capacity measure: the images follow the screen, without a 60 Hz timer.
  pub unthrottled: bool,
  /// Startup frames remaining, see [`DRIVER_WARMUP_FRAMES`].
  pub warmup_frames: u32,
  /// The bench pins `App::now`: widgets that redraw themselves must draw at that instant, not at the real one.
  pub pinned_clock: bool,
}

impl Default for VisualState {
  fn default() -> Self {
    Self {
      bar: BarBackground::default(),
      tvk: TvkBars::default(),
      shape: CoverShape::default(),
      liquid: LiquidWave::default(),
      liquid_points: Vec::new(),
      bar_width: 1248.0,
      freq: [0; FREQ_BINS],
      last_tick: None,
      mesh_started: None,
      mesh_key: None,
      blurred: HashMap::new(),
      blur_in_flight: HashSet::new(),
      cover_bg: Layer::default(),
      immersive_bg: Layer::default(),
      immersive_cache: Vec::new(),
      tvk_orbs: Default::default(),
      banner: Layer::default(),
      custom_bg: Layer::default(),
      hero_bg: Layer::default(),
      unthrottled: false,
      warmup_frames: 0,
      pinned_clock: false,
    }
  }
}

impl VisualState {
  /// A fade or a wait requests the next frame.
  #[must_use]
  pub fn layers_active(&self) -> bool {
    [
      &self.cover_bg,
      &self.immersive_bg,
      &self.banner,
      &self.custom_bg,
      &self.hero_bg,
    ]
    .into_iter()
    .chain(&self.tvk_orbs)
    .any(Layer::active)
  }
}

/// Background to compute: the source image and its blur.
#[derive(Debug, Clone, PartialEq)]
pub struct WantedBlur {
  pub source: ImageKey,
  pub key: BlurKey,
}

/// Blur computation to start.
#[derive(Debug, Clone)]
pub struct BlurJob {
  pub key: BlurKey,
  pub width: u32,
  pub height: u32,
  pub pixels: bytes::Bytes,
}

impl App {
  fn blur_request(
    &self,
    sigma_tenths: u32,
    zoom_percent: u32,
    saturate_percent: u32,
  ) -> BlurRequest {
    let window = self.window.size.unwrap_or(DEFAULT_WINDOW);
    let bucket =
      |value: f32| ((value / WINDOW_BUCKET as f32).round() as u32).max(1) * WINDOW_BUCKET;
    let aspect = (window.width / window.height.max(1.0) * ASPECT_BUCKET).round() / ASPECT_BUCKET;
    BlurRequest {
      sigma_tenths,
      aspect_tenths: (aspect * 10.0) as u32,
      zoom_percent,
      saturate_percent,
      window_width: bucket(window.width),
    }
  }

  /// Cover of a track: `cover` of `riff_track_art`, otherwise its own. Animated covers are not carried.
  #[must_use]
  pub fn cover_of(&self, track: &Track) -> Option<String> {
    let art = &self.settings.visual.track_art;
    if art.as_object().is_some_and(serde_json::Map::is_empty) {
      return track.thumb_url();
    }
    art
      .get(track.canonical_id(&self.data.platform))
      .and_then(|entry| entry.get("cover"))
      .and_then(serde_json::Value::as_str)
      .filter(|url| !url.is_empty() && !is_animated(url))
      .map(str::to_string)
      .or_else(|| track.thumb_url())
  }

  /// Banner of the current track: `riff_track_art`, `riff_banner_media`, then its cover.
  #[must_use]
  pub fn banner_url(&self) -> Option<String> {
    let visual = &self.settings.visual;
    if !visual.banners || !visual.track_banners {
      return None;
    }
    let track = self.player.current.as_ref()?;
    let own = visual
      .track_banner(&track.canonical_id(&self.data.platform))
      .map(str::to_string);
    let chosen = own
      .or_else(|| (!visual.banner_media.is_empty()).then(|| visual.banner_media.clone()))
      .or_else(|| self.cover_of(track))?;
    (!is_video(&chosen)).then_some(chosen)
  }

  /// Blur, opacity and fade of the current track's banner: those of the track when `bannerCustomFx` is active, otherwise the globals.
  #[must_use]
  pub fn banner_effects(&self) -> (u32, u32, u32) {
    let visual = &self.settings.visual;
    let global = (
      visual.banner_blur,
      visual.banner_opacity,
      visual.banner_fade,
    );
    let Some(track) = self.player.current.as_ref() else {
      return global;
    };
    let fx = visual.track_fx(&track.canonical_id(&self.data.platform));
    if fx.enabled {
      (fx.blur, fx.opacity, fx.fade)
    } else {
      global
    }
  }

  /// Image shown for a track's banner in its window: its own, the global one, then its cover. Videos are omitted.
  #[must_use]
  pub fn banner_preview(&self, track: &Track) -> Option<String> {
    let visual = &self.settings.visual;
    let own = visual.track_banner(&track.canonical_id(&self.data.platform));
    let global = (!visual.banner_media.is_empty()).then_some(visual.banner_media.as_str());
    own
      .or(global)
      .map(str::to_string)
      .or_else(|| self.cover_of(track))
      .filter(|url| !is_video(url))
  }

  /// Custom background: videos are not carried.
  #[must_use]
  pub fn background_url(&self) -> Option<&str> {
    let url = self.settings.visual.bg_url.as_str();
    (!url.is_empty() && !is_video(url)).then_some(url)
  }

  /// Key of the current track's cover background.
  #[must_use]
  pub fn cover_bg_key(&self) -> Option<BlurKey> {
    if self.immersive_active() || !self.settings.visual.cover_bg {
      return None;
    }
    let url = self.cover_of(self.player.current.as_ref()?)?;
    Some(BlurKey::new(
      &url,
      &self.blur_request(COVER_BG_SIGMA_TENTHS, COVER_BG_ZOOM, COVER_BG_SATURATE),
    ))
  }

  /// 320x180 immersive background key for the current track.
  #[must_use]
  pub fn immersive_bg_key(&self) -> Option<BlurKey> {
    if !self.immersive_active() {
      return None;
    }
    let url = self.cover_of(self.player.current.as_ref()?)?;
    Some(BlurKey::immersive(
      &url,
      self.settings.immersive.blur,
      self.settings.immersive.color_mix,
    ))
  }

  /// 320x180 immersive background key for the next unblocked track in the queue (eager precompute).
  /// Waits until the current background is ready so it does not contend with the active track or live sliders.
  #[must_use]
  pub fn immersive_next_bg_key(&self) -> Option<BlurKey> {
    if !self.immersive_active()
      || self.player.current.is_none()
      || self.player.shuffle
      || self.player.repeat
    {
      return None;
    }
    let current_key = self.immersive_bg_key();
    let current_ready = current_key.as_ref().is_none_or(|key| {
      self
        .visuals
        .immersive_cache
        .iter()
        .any(|(cached, _)| cached == key)
    });
    if !current_ready {
      return None;
    }
    let idx = self.player.index?;
    let next = self
      .player
      .queue
      .iter()
      .skip(idx + 1)
      .find(|track| !self.data.is_blocked(track))?;
    let url = self.cover_of(next).filter(|u| !u.is_empty())?;
    let key = BlurKey::immersive(
      &url,
      self.settings.immersive.blur,
      self.settings.immersive.color_mix,
    );
    (current_key.as_ref() != Some(&key)).then_some(key)
  }

  /// Key of a piece of the full-screen view background: an orb (0 to 3) or the vignette ([`SHADE_PART`]). The fading view keeps its background.
  #[must_use]
  pub fn tvk_bg_key(&self, part: u8) -> Option<BlurKey> {
    if !self.tvk_shown() {
      return None;
    }
    let url = self.cover_of(self.player.current.as_ref()?)?;
    let mut key = BlurKey::new(&url, &self.blur_request(TVK_BG_BLUR * 10, 100, 100));
    key.ambient = Some(part);
    Some(key)
  }

  /// Key of the blurred custom background.
  #[must_use]
  pub fn custom_bg_key(&self) -> Option<BlurKey> {
    if self.immersive_active() {
      return None;
    }
    let blur = self.settings.visual.bg_blur;
    let url = self.background_url().filter(|_| blur > 0)?;
    Some(BlurKey::new(
      url,
      &self.blur_request(blur * 10, BANNER_ZOOM, 100),
    ))
  }

  /// Cover of the screen's `.hero-fx` halo: that of the open playlist (`app.js:13417-13424`) or of the open album
  /// (`app.js:9642-9644`, `backgroundImage` of `#album-hero-fx`, without mosaic or flat fill).
  #[must_use]
  pub fn hero_url(&self) -> Option<String> {
    self.hero_url_on(self.screen)
  }

  /// Cover of the halo that `screen` would have: decides the veil of the entries before the screen is displayed.
  #[must_use]
  pub fn hero_url_on(&self, screen: Screen) -> Option<String> {
    match screen {
      Screen::Liked => self.data.liked_custom_cover().map(str::to_string),
      Screen::PlaylistDetail => {
        let playlist = self.data.playlist(self.ui.playlist_id.as_deref()?)?;
        crate::screens::common::playlist_cover_url(playlist)
      }
      Screen::Album => self
        .ui
        .album
        .album
        .cover
        .clone()
        .filter(|url| !url.is_empty()),
      _ => None,
    }
  }

  /// Halo key: whole window over 70 % of its height, enlarged by 1.3 (`blur(70px)` after `scale(1.3)`).
  #[must_use]
  pub fn hero_key(&self) -> Option<BlurKey> {
    let url = self.hero_url()?;
    let window = self.window.size.unwrap_or(DEFAULT_WINDOW);
    let mut request = self.blur_request(
      (hero::HERO_BLUR * 10.0).round() as u32,
      (hero::HERO_SCALE * 100.0).round() as u32,
      hero::HERO_SATURATE_PERCENT,
    );
    let aspect = window.width / (window.height * hero::HERO_HEIGHT_SHARE).max(1.0);
    request.aspect_tenths = ((aspect * ASPECT_BUCKET).round() / ASPECT_BUCKET * 10.0) as u32;
    Some(BlurKey::new(&url, &request))
  }

  /// Key of the blurred banner.
  #[must_use]
  pub fn banner_key(&self) -> Option<BlurKey> {
    let url = self.banner_url().filter(|_| self.panel_shown())?;
    Some(BlurKey::new(
      &url,
      &self.blur_request(self.banner_effects().0 * 10, BANNER_ZOOM, 100),
    ))
  }

  /// Backgrounds needed at this instant.
  #[must_use]
  pub fn wanted_blurs(&self) -> Vec<WantedBlur> {
    let thumb = |key: BlurKey| WantedBlur {
      source: ImageKey::new(&key.url, images::SIZE_CARD),
      key,
    };
    let hero = |key: BlurKey| WantedBlur {
      source: ImageKey::new(&key.url, images::SIZE_HERO),
      key,
    };
    self
      .cover_bg_key()
      .map(thumb)
      .into_iter()
      .chain(self.immersive_bg_key().map(thumb))
      .chain(self.immersive_next_bg_key().map(thumb))
      .chain(
        (0..=SHADE_PART)
          .filter_map(|part| self.tvk_bg_key(part))
          .map(thumb),
      )
      .chain(self.banner_key().map(thumb))
      .chain(self.custom_bg_key().map(hero))
      .chain(self.hero_key().map(hero))
      .collect()
  }

  /// Image of the requested blur: ready, or pending. Without a key, the role has nothing to show.
  fn blur_target(&self, key: Option<BlurKey>) -> Target {
    key.map_or(Target::Empty, |key| {
      self
        .visuals
        .blurred
        .get(&key)
        .or_else(|| {
          self
            .visuals
            .immersive_cache
            .iter()
            .rev()
            .find(|(cached, _)| *cached == key)
            .map(|(_, handle)| handle)
        })
        .cloned()
        .map_or(Target::Pending, Target::Ready)
    })
  }

  fn raw_target(&self, url: &str, size: u32) -> Target {
    self
      .images
      .get(&ImageKey::new(url, size))
      .cloned()
      .map_or(Target::Pending, Target::Ready)
  }

  /// What each role must show: `Off` when the setting, the view or the track is missing (immediate removal), `Empty` when
  /// the track has no image.
  fn layer_targets(&self) -> ([Target; 5], [Target; 5]) {
    let visual = &self.settings.visual;
    let playing = self.player.current.is_some();
    let immersive_active = self.immersive_active();
    let cover = if !immersive_active && visual.cover_bg && playing {
      self.blur_target(self.cover_bg_key())
    } else {
      Target::Off
    };
    let immersive = if immersive_active {
      if playing {
        self.blur_target(self.immersive_bg_key())
      } else {
        Target::Empty
      }
    } else {
      Target::Off
    };
    let tvk = if self.tvk_shown() && playing {
      std::array::from_fn(|part| self.blur_target(self.tvk_bg_key(part as u8)))
    } else {
      std::array::from_fn(|_| Target::Off)
    };
    let banner = if visual.banners && visual.track_banners && playing && self.panel_shown() {
      match self.banner_url() {
        None => Target::Empty,
        Some(_) if self.banner_effects().0 > 0 => self.blur_target(self.banner_key()),
        Some(url) => self.raw_target(&url, images::SIZE_CARD),
      }
    } else {
      Target::Off
    };
    let custom = if immersive_active {
      Target::Off
    } else {
      match self.background_url() {
        None => Target::Off,
        Some(url) => match self.custom_bg_key() {
          Some(key) => self.blur_target(Some(key)),
          None => self.raw_target(url, images::SIZE_HERO),
        },
      }
    };
    let halo = match self.hero_key() {
      Some(key) => self.blur_target(Some(key)),
      None => Target::Off,
    };
    ([cover, banner, custom, halo, immersive], tvk)
  }

  /// Updates the visuals: new image ready, fades advancing, wait too long.
  pub fn sync_layers(&mut self, now: Instant) {
    let ([cover, banner, custom, halo, immersive], tvk) = self.layer_targets();
    let visuals = &mut self.visuals;
    visuals
      .cover_bg
      .update(LayerRole::CoverBackground, cover, now);
    visuals
      .immersive_bg
      .update(LayerRole::ImmersiveBackground, immersive, now);
    for (layer, target) in visuals.tvk_orbs.iter_mut().zip(tvk) {
      layer.update(LayerRole::FullScreenBackground, target, now);
    }
    visuals.banner.update(LayerRole::Banner, banner, now);
    visuals
      .custom_bg
      .update(LayerRole::CustomBackground, custom, now);
    visuals.hero_bg.update(LayerRole::Hero, halo, now);
  }

  /// Backgrounds to compute now: their source image is loaded. The backgrounds that became useless are forgotten; the displayed image
  /// stays in its [`Layer`] until the next one arrives.
  pub fn take_blur_jobs(&mut self) -> Vec<BlurJob> {
    self.sync_layers(Instant::now());
    let wanted = self.wanted_blurs();
    let visuals = &mut self.visuals;
    visuals
      .blurred
      .retain(|key, _| wanted.iter().any(|item| item.key == *key));
    let mut jobs = Vec::new();
    for item in wanted {
      if visuals.blurred.contains_key(&item.key) || visuals.blur_in_flight.contains(&item.key) {
        continue;
      }
      if let Some(pos) = visuals
        .immersive_cache
        .iter()
        .position(|(cached, _)| *cached == item.key)
      {
        let entry = visuals.immersive_cache.remove(pos);
        visuals.immersive_cache.push(entry);
        continue;
      }
      if let Some(Handle::Rgba {
        width,
        height,
        pixels,
        ..
      }) = self.images.get(&item.source)
      {
        visuals.blur_in_flight.insert(item.key.clone());
        jobs.push(BlurJob {
          key: item.key,
          width: *width,
          height: *height,
          pixels: pixels.clone(),
        });
      }
    }
    jobs
  }

  /// Result of a blur computation.
  pub fn blur_ready(&mut self, key: &BlurKey, decoded: Option<Decoded>) {
    self.visuals.blur_in_flight.remove(key);
    if let Some(decoded) = decoded {
      let handle = Handle::from_rgba(decoded.width, decoded.height, decoded.rgba);
      if key.ambient == Some(IMMERSIVE_PART) {
        let cache = &mut self.visuals.immersive_cache;
        if let Some(pos) = cache.iter().position(|(cached, _)| cached == key) {
          cache.remove(pos);
        }
        cache.push((key.clone(), handle));
        if cache.len() > IMMERSIVE_CACHE_CAPACITY {
          cache.remove(0);
        }
      } else {
        self.visuals.blurred.insert(key.clone(), handle);
      }
    }
  }
}

/// Video, or GIF: the application's image decoder only reads JPEG and PNG.
fn is_animated(url: &str) -> bool {
  is_video(url)
    || url
      .to_ascii_lowercase()
      .split('?')
      .next()
      .unwrap_or("")
      .ends_with(".gif")
}

/// `/\.(mp4|webm)($|\?)/i`.
#[must_use]
pub fn is_video(url: &str) -> bool {
  let lower = url.to_ascii_lowercase();
  let path = lower.split('?').next().unwrap_or("");
  path.ends_with(".mp4") || path.ends_with(".webm")
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::I18n;
  use crate::settings::NativeSettings;
  use crate::user_data::UserData;
  use crate::window::PersistedWindowState;
  use iced::Size;
  use material_colors::color::Rgb;

  fn track() -> Track {
    Track {
      id: Some("id1".into()),
      thumbnail: Some("https://exemple.org/p.jpg".into()),
      platform: Some("ytmusic".into()),
      ..Track::default()
    }
  }

  fn app() -> App {
    let mut app = App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
    .with_data(UserData::default());
    app.window.size = Some(Size::new(1280.0, 800.0));
    app.player.current = Some(track());
    app
  }

  fn decoded() -> Decoded {
    Decoded {
      width: 2,
      height: 2,
      rgba: vec![0; 16],
    }
  }

  #[test]
  fn videos_are_recognized_with_or_without_a_query() {
    assert!(is_video("a.MP4") && is_video("b.webm?x=1"));
    assert!(!is_video("c.png") && !is_video("d.mp4.png"));
  }

  #[test]
  fn no_blur_is_wanted_by_default() {
    assert!(app().wanted_blurs().is_empty());
  }

  #[test]
  fn the_cover_background_waits_for_the_cover_then_runs_once() {
    let mut app = app();
    app.settings.visual.cover_bg = true;
    assert!(app.take_blur_jobs().is_empty(), "cover not loaded yet");
    app.images.insert(
      ImageKey::new("https://exemple.org/p.jpg", images::SIZE_CARD),
      decoded(),
    );
    let jobs = app.take_blur_jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].key.sigma_tenths, 880);
    assert_eq!((jobs[0].width, jobs[0].height), (2, 2));
    assert!(
      app.take_blur_jobs().is_empty(),
      "computation already started"
    );
    let key = jobs[0].key.clone();
    app.blur_ready(&key, Some(decoded()));
    assert!(app.visuals.blurred.contains_key(&key));
    assert!(app.take_blur_jobs().is_empty(), "already computed");
  }

  #[test]
  fn a_failed_blur_can_be_asked_again_and_a_stale_one_is_forgotten() {
    let mut app = app();
    app.settings.visual.cover_bg = true;
    app.images.insert(
      ImageKey::new("https://exemple.org/p.jpg", images::SIZE_CARD),
      decoded(),
    );
    let key = app.take_blur_jobs()[0].key.clone();
    app.blur_ready(&key, None);
    assert_eq!(app.take_blur_jobs().len(), 1);
    app.blur_ready(&key, Some(decoded()));
    app.settings.visual.cover_bg = false;
    assert!(app.take_blur_jobs().is_empty());
    assert!(app.visuals.blurred.is_empty());
  }

  fn banner_app() -> App {
    let mut app = app();
    app.settings.visual.banners = true;
    app.settings.visual.track_banners = true;
    app.settings.side_panel = crate::ui::SidePanel::Lyrics;
    app.images.insert(
      ImageKey::new("https://exemple.org/p.jpg", images::SIZE_CARD),
      decoded(),
    );
    app
  }

  fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
  }

  fn id(handle: &Option<Handle>) -> Option<String> {
    handle.as_ref().map(|handle| format!("{:?}", handle.id()))
  }

  /// Starts then finishes the requested blur computation, like `BlurReady`. Real time is only used here: the fades are
  /// checked with `sync_layers` and chosen instants.
  fn compute_blurs(app: &mut App) {
    for job in app.take_blur_jobs() {
      app.blur_ready(&job.key, Some(decoded()));
    }
  }

  /// Moves to the next track, with a `cover` cover, or without a cover.
  fn next_title(app: &mut App, cover: Option<&str>) {
    app.player.current = Some(Track {
      id: Some("id2".into()),
      thumbnail: cover.map(str::to_string),
      platform: Some("ytmusic".into()),
      ..Track::default()
    });
  }

  fn load(app: &mut App, url: &str) {
    app
      .images
      .insert(ImageKey::new(url, images::SIZE_CARD), decoded());
  }

  #[test]
  fn the_previous_blur_stays_until_the_new_one_is_ready_then_is_forgotten() {
    let mut app = banner_app();
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    let old = id(&app.visuals.banner.current);
    assert!(
      old.is_some() && app.visuals.banner.fade.is_none(),
      "first visual: no fade"
    );
    app.settings.visual.banner_blur = 9;
    let jobs = app.take_blur_jobs();
    assert_eq!(jobs.len(), 1, "the new one is started");
    assert_eq!(
      id(&app.visuals.banner.current),
      old,
      "the old one stays displayed"
    );
    app.blur_ready(&jobs[0].key, Some(decoded()));
    app.sync_layers(t0 + ms(50));
    let fade = app.visuals.banner.fade.as_ref().expect("cross-fade");
    assert_eq!(id(&fade.from), old);
    assert_ne!(id(&app.visuals.banner.current), old);
    app.take_blur_jobs();
    assert_eq!(app.visuals.blurred.len(), 1, "the old blur is forgotten");
  }

  #[test]
  fn the_previous_title_stays_until_the_next_one_is_ready_then_fades_and_stops() {
    let mut app = banner_app();
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    let old = id(&app.visuals.banner.current);
    next_title(&mut app, Some("https://exemple.org/q.jpg"));
    app.sync_layers(t0 + ms(100));
    assert_eq!(id(&app.visuals.banner.current), old, "old one kept");
    assert!(app.visuals.banner.fade.is_none());
    assert!(app.animation_needed(), "the wait is bounded by a delay");
    load(&mut app, "https://exemple.org/q.jpg");
    compute_blurs(&mut app);
    app.sync_layers(t0 + ms(200));
    let fade = app.visuals.banner.fade.as_ref().expect("fade");
    assert_eq!(id(&fade.from), old);
    app.sync_layers(t0 + ms(350));
    let mid = app.visuals.banner.fade.as_ref().unwrap().progress;
    assert!(
      mid > 0.5 && mid < 1.0,
      "curve (0.2, 0, 0, 1): ahead at mid-duration"
    );
    app.sync_layers(t0 + ms(500));
    assert!(app.visuals.banner.fade.is_none());
    assert!(app.visuals.banner.current.is_some());
    assert!(!app.animation_needed(), "nothing to redraw afterwards");
    assert_eq!(app.visuals.blurred.len(), 1, "one previous image at most");
  }

  #[test]
  fn a_slow_image_fades_to_empty_after_the_limit_then_fades_in() {
    let mut app = banner_app();
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    next_title(&mut app, Some("https://exemple.org/lent.jpg"));
    app.sync_layers(t0 + ms(100));
    app.sync_layers(t0 + PENDING_LIMIT + ms(99));
    assert!(app.visuals.banner.current.is_some(), "before the delay");
    app.sync_layers(t0 + PENDING_LIMIT + ms(100));
    assert!(app.visuals.banner.current.is_none());
    assert!(
      app.visuals.banner.fade.as_ref().unwrap().from.is_some(),
      "fade to nothing"
    );
    assert!(app.animation_needed());
    app.sync_layers(t0 + PENDING_LIMIT + ms(500));
    assert!(app.visuals.banner.fade.is_none() && !app.animation_needed());
    load(&mut app, "https://exemple.org/lent.jpg");
    compute_blurs(&mut app);
    app.sync_layers(t0 + PENDING_LIMIT + ms(600));
    let fade = app.visuals.banner.fade.as_ref().expect("fade-in");
    assert!(fade.from.is_none() && app.visuals.banner.current.is_some());
  }

  #[test]
  fn a_title_without_a_cover_fades_to_empty_at_once() {
    let mut app = banner_app();
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    next_title(&mut app, None);
    app.sync_layers(t0 + ms(10));
    assert!(app.visuals.banner.current.is_none());
    assert!(
      app
        .visuals
        .banner
        .fade
        .as_ref()
        .is_some_and(|fade| fade.from.is_some())
    );
    app.sync_layers(t0 + ms(400));
    assert!(app.visuals.banner.fade.is_none() && !app.animation_needed());
  }

  #[test]
  fn the_raw_banner_without_blur_fades_too() {
    let mut app = banner_app();
    app.settings.visual.banner_blur = 0;
    let t0 = Instant::now();
    app.sync_layers(t0);
    let old = id(&app.visuals.banner.current);
    assert!(
      old.is_some(),
      "raw image shown without going through blurred"
    );
    next_title(&mut app, Some("https://exemple.org/q.jpg"));
    app.sync_layers(t0 + ms(10));
    assert_eq!(id(&app.visuals.banner.current), old);
    load(&mut app, "https://exemple.org/q.jpg");
    app.sync_layers(t0 + ms(20));
    assert_eq!(id(&app.visuals.banner.fade.as_ref().unwrap().from), old);
    app.sync_layers(t0 + ms(400));
    assert!(app.visuals.banner.fade.is_none() && !app.animation_needed());
  }

  #[test]
  fn the_cover_and_full_screen_backgrounds_fade_on_a_new_title() {
    let mut app = app();
    app.settings.visual.cover_bg = true;
    app.lyrics.tvk_open = true;
    load(&mut app, "https://exemple.org/p.jpg");
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    let before = (
      id(&app.visuals.cover_bg.current),
      id(&app.visuals.tvk_orbs[0].current),
    );
    assert!(before.0.is_some() && before.1.is_some());
    next_title(&mut app, Some("https://exemple.org/q.jpg"));
    load(&mut app, "https://exemple.org/q.jpg");
    compute_blurs(&mut app);
    app.sync_layers(t0 + ms(50));
    assert_eq!(
      id(&app.visuals.cover_bg.fade.as_ref().unwrap().from),
      before.0
    );
    assert_eq!(
      id(&app.visuals.tvk_orbs[0].fade.as_ref().unwrap().from),
      before.1
    );
    app.sync_layers(t0 + ms(50) + ms(699));
    assert!(app.visuals.cover_bg.fade.is_some(), "700 ms");
    assert!(app.visuals.tvk_orbs[0].fade.is_none(), "600 ms");
    app.sync_layers(t0 + ms(50) + ms(700));
    assert!(!app.visuals.layers_active());
  }

  #[test]
  fn a_custom_background_keeps_the_old_blur_without_fading() {
    let mut app = app();
    app.settings.visual.bg_url = "background.png".into();
    app.settings.visual.bg_blur = 8;
    app.images.insert(
      ImageKey::new("background.png", images::SIZE_HERO),
      decoded(),
    );
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    let old = id(&app.visuals.custom_bg.current);
    assert!(old.is_some());
    app.settings.visual.bg_blur = 12;
    let jobs = app.take_blur_jobs();
    assert_eq!(id(&app.visuals.custom_bg.current), old);
    app.blur_ready(&jobs[0].key, Some(decoded()));
    app.sync_layers(t0 + ms(10));
    assert_ne!(id(&app.visuals.custom_bg.current), old);
    assert!(app.visuals.custom_bg.fade.is_none() && !app.animation_needed());
  }

  #[test]
  fn turning_a_setting_off_removes_the_visual_at_once() {
    let mut app = banner_app();
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    next_title(&mut app, Some("https://exemple.org/q.jpg"));
    app.sync_layers(t0 + ms(10));
    app.settings.visual.banners = false;
    app.sync_layers(t0 + ms(20));
    assert!(app.visuals.banner.current.is_none() && app.visuals.banner.fade.is_none());
    assert!(!app.animation_needed(), "wait abandoned");
    app.settings.visual.banners = true;
    app.settings.side_panel = crate::ui::SidePanel::Closed;
    app.sync_layers(t0 + ms(30));
    assert!(app.visuals.banner.current.is_none(), "panel closed");
    app.settings.visual.cover_bg = true;
    load(&mut app, "https://exemple.org/q.jpg");
    compute_blurs(&mut app);
    app.sync_layers(t0 + ms(40));
    assert!(app.visuals.cover_bg.current.is_some());
    app.player.current = None;
    app.sync_layers(t0 + ms(50));
    assert!(app.visuals.cover_bg.current.is_none(), "no more track");
  }

  #[test]
  fn the_crossfade_keeps_the_opacity_at_both_ends_and_the_curves_are_those_of_riff() {
    assert_eq!(crossfade_opacities(0.6, 0.0), (0.6, 0.0));
    assert_eq!(crossfade_opacities(0.6, 1.0), (0.0, 0.6));
    assert_eq!(crossfade_opacities(1.0, 1.0), (0.0, 1.0));
    let (below, top) = crossfade_opacities(1.0, 0.25);
    assert!((below - 1.0).abs() < 1e-6 && (top - 0.25).abs() < 1e-6);
    let ease = LayerRole::CoverBackground.fade().1;
    assert!(
      (bezier_ease(ease, 0.5) - 0.8).abs() < 0.05,
      "ease: about 0.8 at mid-course"
    );
    assert_eq!((bezier_ease(ease, 0.0), bezier_ease(ease, 1.0)), (0.0, 1.0));
    assert_eq!(LayerRole::Banner.fade().0, ms(300));
    assert_eq!(LayerRole::FullScreenBackground.fade().0, ms(600));
  }

  #[test]
  fn bezier_ease_keeps_the_overshooting_curves_of_the_toast() {
    // `dropletToastIn`: `cubic-bezier(0.22, 1.35, 0.36, 1)` goes above 1 before coming back (y1 > 1).
    let droplet = [0.22, 1.35, 0.36, 1.0];
    let peak = (1..100)
      .map(|step| bezier_ease(droplet, step as f32 / 100.0))
      .fold(0.0_f32, f32::max);
    assert!(peak > 1.03 && peak < 1.1, "{peak}");
    // Point computed by hand: s = 0.235 gives x = 0.15 and y = 0.697.
    assert!((bezier_ease(droplet, 0.15) - 0.697).abs() < 0.01);
    assert_eq!(
      (bezier_ease(droplet, 0.0), bezier_ease(droplet, 1.0)),
      (0.0, 1.0)
    );
    // `ease-in-out` of `g-dash` is 0.5 at the middle.
    assert!((bezier_ease([0.42, 0.0, 0.58, 1.0], 0.5) - 0.5).abs() < 0.01);
  }

  #[test]
  fn bezier_ease_keeps_the_karaoke_panel_curve_below_one() {
    // `tvk-panel`: `cubic-bezier(0.22, 1, 0.36, 1)` (y1 = y2 = 1) rises without ever exceeding 1: y(s) = 1 - (1 - s)^3.
    let panel = [0.22, 1.0, 0.36, 1.0];
    let peak = (1..100)
      .map(|step| bezier_ease(panel, step as f32 / 100.0))
      .fold(0.0_f32, f32::max);
    assert!(peak <= 1.0, "{peak}");
    // s = 0.5: x = 3 * 0.25 * 0.5 * 0.22 + 3 * 0.5 * 0.25 * 0.36 + 0.125 = 0.3425 and y = 1 - 0.125 = 0.875.
    assert!((bezier_ease(panel, 0.3425) - 0.875).abs() < 0.002);
    // Same point by hand for the overshooting curve `(0.22, 1.35, 0.36, 1)`: y = 1.00625.
    assert!((bezier_ease([0.22, 1.35, 0.36, 1.0], 0.3425) - 1.00625).abs() < 0.002);
  }

  #[test]
  fn the_full_screen_view_uses_its_own_blur() {
    let mut app = app();
    app.lyrics.tvk_open = true;
    assert_eq!(app.wanted_blurs()[0].key.sigma_tenths, 220);
  }

  #[test]
  fn a_custom_background_is_only_computed_when_blurred() {
    let mut app = app();
    app.settings.visual.bg_url = "background.png".into();
    assert!(app.wanted_blurs().is_empty());
    assert_eq!(app.background_url(), Some("background.png"));
    app.settings.visual.bg_blur = 8;
    assert_eq!(app.wanted_blurs()[0].source.size, images::SIZE_HERO);
    app.settings.visual.bg_url = "background.webm".into();
    assert_eq!(app.background_url(), None, "video not carried");
    assert!(app.wanted_blurs().is_empty());
  }

  #[test]
  fn the_banner_follows_the_priorities_of_riff() {
    let mut app = app();
    assert_eq!(app.banner_url(), None, "disabled by default");
    app.settings.visual.track_banners = true;
    assert_eq!(
      app.banner_url().as_deref(),
      Some("https://exemple.org/p.jpg")
    );
    app.settings.visual.banner_media = "global.png".into();
    assert_eq!(app.banner_url().as_deref(), Some("global.png"));
    app.settings.visual.track_art =
      serde_json::json!({ "ytmusic:id1": { "banner": "propre.png" } });
    assert_eq!(app.banner_url().as_deref(), Some("propre.png"));
    app.settings.visual.track_art =
      serde_json::json!({ "ytmusic:id1": { "banner": "propre.webm" } });
    assert_eq!(app.banner_url(), None, "animated banner not carried");
    app.settings.visual.banners = false;
    app.settings.visual.track_art = serde_json::json!({});
    assert_eq!(app.banner_url(), None);
  }

  #[test]
  fn a_custom_cover_replaces_the_cover_of_its_track_only() {
    let mut app = app();
    let current = track();
    assert_eq!(
      app.cover_of(&current).as_deref(),
      Some("https://exemple.org/p.jpg")
    );
    app.settings.visual.track_art = serde_json::json!({ "ytmusic:id1": { "cover": "propre.png" } });
    assert_eq!(app.cover_of(&current).as_deref(), Some("propre.png"));
    let other = Track {
      id: Some("id2".into()),
      thumbnail: Some("other.png".into()),
      platform: Some("ytmusic".into()),
      ..Track::default()
    };
    assert_eq!(app.cover_of(&other).as_deref(), Some("other.png"));
  }

  #[test]
  fn an_animated_cover_keeps_the_cover_of_the_track() {
    let mut app = app();
    for url in ["a.mp4", "a.webm", "a.GIF"] {
      app.settings.visual.track_art = serde_json::json!({ "ytmusic:id1": { "cover": url } });
      assert_eq!(
        app.cover_of(&track()).as_deref(),
        Some("https://exemple.org/p.jpg"),
        "{url}"
      );
    }
  }

  #[test]
  fn a_small_resize_keeps_the_computed_background() {
    let mut app = app();
    app.settings.visual.cover_bg = true;
    let before = app.cover_bg_key();
    app.window.size = Some(Size::new(1300.0, 815.0));
    assert_eq!(app.cover_bg_key(), before);
  }

  #[test]
  fn immersive_mode_crossfades_caches_lru_and_supersedes_cover_and_custom_bg() {
    let mut app = app();
    app.settings.theme_mode = crate::settings::ThemeMode::Immersive;
    app.settings.visual.cover_bg = true;
    app.settings.visual.bg_url = "fond.png".into();
    app.settings.visual.bg_blur = 8;
    assert!(app.cover_bg_key().is_none());
    assert!(app.custom_bg_key().is_none());
    assert!(app.immersive_bg_key().is_some());

    load(&mut app, "https://exemple.org/p.jpg");
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    let first = id(&app.visuals.immersive_bg.current);
    assert!(first.is_some());
    assert!(
      app.visuals.immersive_bg.fade.is_some(),
      "first cover fades in from dark fallback"
    );
    app.sync_layers(t0 + ms(500));
    let mid_fade = app
      .visuals
      .immersive_bg
      .fade
      .as_ref()
      .expect("1000 ms smoothstep fade still running at 500 ms");
    assert!(
      (mid_fade.progress - 0.5).abs() < 0.02,
      "smoothstep midpoint expected near 0.5, got {}",
      mid_fade.progress
    );
    app.sync_layers(t0 + ms(1050));
    assert!(app.visuals.immersive_bg.fade.is_none());

    next_title(&mut app, Some("https://exemple.org/q.jpg"));
    load(&mut app, "https://exemple.org/q.jpg");
    compute_blurs(&mut app);
    app.sync_layers(t0 + ms(1100));
    assert_eq!(
      id(&app.visuals.immersive_bg.fade.as_ref().unwrap().from),
      first
    );

    // Returning to p.jpg hits the LRU cache (0 blur jobs).
    next_title(&mut app, Some("https://exemple.org/p.jpg"));
    assert!(app.take_blur_jobs().is_empty(), "LRU cache hit");
    app.sync_layers(t0 + ms(2200));
    assert_eq!(id(&app.visuals.immersive_bg.current), first);

    // Clearing playback fades back out to empty (dark fallback).
    app.player.current = None;
    app.sync_layers(t0 + ms(3300));
    assert!(app.visuals.immersive_bg.current.is_none());
    assert!(app.visuals.immersive_bg.fade.is_some());
  }

  #[test]
  fn immersive_crossfades_even_when_system_reduced_motion_is_active() {
    let mut app = app();
    app.settings.theme_mode = crate::settings::ThemeMode::Immersive;
    crate::motion::set_reduced(true);
    crate::motion::set_perf(false);

    load(&mut app, "https://exemple.org/p.jpg");
    let t0 = Instant::now();
    compute_blurs(&mut app);
    app.sync_layers(t0);
    assert!(app.visuals.immersive_bg.fade.is_some());

    app.sync_layers(t0 + ms(1050));
    assert!(app.visuals.immersive_bg.fade.is_none());

    next_title(&mut app, Some("https://exemple.org/q.jpg"));
    load(&mut app, "https://exemple.org/q.jpg");
    compute_blurs(&mut app);
    app.sync_layers(t0 + ms(1100));
    assert!(app.visuals.immersive_bg.fade.is_some());

    crate::motion::set_reduced(false);
  }

  #[test]
  fn immersive_perf_mode_keeps_background_with_instant_cut() {
    let mut app = app();
    app.settings.theme_mode = crate::settings::ThemeMode::Immersive;
    app.settings.perf_mode = true;
    crate::motion::set_perf(true);
    load(&mut app, "https://exemple.org/p.jpg");
    compute_blurs(&mut app);
    app.sync_layers(Instant::now());
    assert!(app.visuals.immersive_bg.current.is_some());
    assert!(app.visuals.immersive_bg.fade.is_none());
    app.settings.perf_mode = false;
    crate::motion::set_perf(false);
  }

  #[test]
  fn immersive_prefetches_next_unblocked_track_for_zero_latency_crossfade() {
    let mut app = app();
    app.settings.theme_mode = crate::settings::ThemeMode::Immersive;
    let url_a = "https://exemple.org/a.jpg";
    let url_blocked = "https://exemple.org/blocked.jpg";
    let url_b = "https://exemple.org/b.jpg";
    let track_of = |id: &str, url: &str| Track {
      id: Some(id.into()),
      thumbnail: Some(url.into()),
      platform: Some("ytmusic".into()),
      ..Track::default()
    };
    let track_a = track_of("a", url_a);
    let track_blocked = track_of("blocked", url_blocked);
    let track_b = track_of("b", url_b);
    assert!(app.data.toggle_block_track(&track_blocked));
    app.player.current = Some(track_a.clone());
    app.player.queue = vec![track_a, track_blocked, track_b.clone()];
    app.player.index = Some(0);

    // Before A is computed, do not contend on B yet.
    assert!(app.immersive_next_bg_key().is_none());
    assert!(
      !app
        .wanted_images()
        .contains(&ImageKey::new(url_b, images::SIZE_CARD))
    );

    // Once A is ready, B (skipping blocked track) is wanted and precomputed silently.
    let t0 = Instant::now();
    load(&mut app, url_a);
    compute_blurs(&mut app);
    app.sync_layers(t0);
    let current_shown = id(&app.visuals.immersive_bg.current);
    assert!(current_shown.is_some());
    assert_eq!(
      app.immersive_next_bg_key().map(|k| k.url),
      Some(url_b.to_string())
    );
    assert!(
      app
        .wanted_images()
        .contains(&ImageKey::new(url_b, images::SIZE_CARD))
    );
    assert!(
      !app
        .wanted_images()
        .contains(&ImageKey::new(url_blocked, images::SIZE_CARD))
    );

    // Finish B in the background: LRU cache warms up without disturbing A.
    load(&mut app, url_b);
    compute_blurs(&mut app);
    assert_eq!(id(&app.visuals.immersive_bg.current), current_shown);

    // Advancing to B hits cache with 0 blur jobs and starts crossfade immediately.
    app.sync_layers(t0 + ms(1050));
    app.player.index = Some(2);
    app.player.current = Some(track_b);
    assert!(app.take_blur_jobs().is_empty(), "instant prefetched hit");
    assert_eq!(
      id(&app.visuals.immersive_bg.fade.as_ref().unwrap().from),
      current_shown
    );
    assert_ne!(id(&app.visuals.immersive_bg.current), current_shown);

    // Shuffle, repeat, or matching cover URL suppresses prefetch.
    app.player.queue.push(track_of("b2", url_b));
    assert!(app.immersive_next_bg_key().is_none());
    app
      .player
      .queue
      .push(track_of("c", "https://exemple.org/c.jpg"));
    app.player.queue.swap(3, 4);
    assert!(app.immersive_next_bg_key().is_some());
    app.player.shuffle = true;
    assert!(app.immersive_next_bg_key().is_none());
    app.player.shuffle = false;
    app.player.repeat = true;
    assert!(app.immersive_next_bg_key().is_none());
  }

  /// Immersive app whose current track has this flat cover: real canvas, real theme, fade over.
  fn immersive_app(cover: [u8; 3]) -> App {
    const SIDE: u32 = 320;
    let mut app = app();
    app.settings.theme_mode = crate::settings::ThemeMode::Immersive;
    let rgba = [cover[0], cover[1], cover[2], 255].repeat((SIDE * SIDE) as usize);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_raw(SIDE, SIDE, rgba.clone())
      .expect("cover")
      .write_to(&mut png, image::ImageFormat::Png)
      .expect("png");
    let source = crate::theme::cover::source_from_image(&png.into_inner()).expect("colour");
    app.update(crate::app::Message::CoverColor(source));
    app.images.insert(
      ImageKey::new("https://exemple.org/p.jpg", images::SIZE_CARD),
      Decoded {
        width: SIDE,
        height: SIDE,
        rgba,
      },
    );
    for job in app.take_blur_jobs() {
      let canvas = crate::visuals::blur::compute(job.width, job.height, &job.pixels, &job.key);
      app.blur_ready(&job.key, canvas);
    }
    let t0 = Instant::now();
    app.sync_layers(t0);
    app.sync_layers(t0 + ms(1050));
    app
  }

  /// Lightest point of the canvas on screen, at the brightness the shader applies to it (sRGB, 0 to 1).
  fn lightest_backdrop(app: &App) -> [f32; 3] {
    let program = crate::screens::backdrop::immersive_program(app);
    let Some(Handle::Rgba { pixels, .. }) = &program.to else {
      panic!("no canvas on screen");
    };
    let weight = |pixel: &&[u8; 4]| {
      let [r, g, b, _] = **pixel;
      crate::theme::contrast::ratio(Rgb::new(r, g, b), Rgb::new(0, 0, 0))
    };
    let lightest = pixels
      .as_chunks::<4>()
      .0
      .iter()
      .max_by(|a, b| weight(a).total_cmp(&weight(b)))
      .expect("pixels");
    std::array::from_fn(|i| f32::from(lightest[i]) / 255.0 * program.brightness)
  }

  /// `color` at `alpha` over `below`, blended in sRGB (iced `web-colors`).
  fn over(color: iced::Color, alpha: f32, below: [f32; 3]) -> [f32; 3] {
    let top = [color.r, color.g, color.b];
    std::array::from_fn(|i| top[i] * alpha + below[i] * (1.0 - alpha))
  }

  #[test]
  fn bright_covers_keep_page_and_panel_text_readable() {
    let byte = |value: f32| (value * 255.0).round() as u8;
    let colour = |c: Rgb| iced::Color::from_rgb8(c.red, c.green, c.blue);
    // Pure green: the lightest canvas the engine's perceived-luminance cap lets through.
    for cover in [[255, 255, 255], [0xff, 0xe6, 0x00], [0, 255, 0]] {
      let app = immersive_app(cover);
      let scheme = &app.theme.scheme;
      let alpha = app.immersive_panel_alpha();
      let backdrop = lightest_backdrop(&app);
      let page = over(colour(scheme.surface_dim), alpha * 0.35, backdrop);
      let rail = app.theme.theme.extended_palette().background.weaker.color;
      let bar = colour(scheme.surface_container_low);
      // `right_panel::background`: 2 % of white in the page colour.
      let dim = colour(scheme.surface_dim);
      let side = iced::Color::from_rgb(
        dim.r * 0.98 + 0.02,
        dim.g * 0.98 + 0.02,
        dim.b * 0.98 + 0.02,
      );
      for (name, surface) in [
        ("page", page),
        ("sidebar", over(rail, alpha, backdrop)),
        ("playbar", over(bar, (alpha * 1.15).min(0.92), backdrop)),
        (
          "compact playbar",
          over(bar, (alpha * 0.75).min(0.85), backdrop),
        ),
        ("right panel", over(side, alpha, page)),
      ] {
        let surface = Rgb::new(byte(surface[0]), byte(surface[1]), byte(surface[2]));
        for (text, colour, required) in [
          ("on_surface", scheme.on_surface, 4.5),
          ("on_surface_variant", scheme.on_surface_variant, 3.0),
        ] {
          let ratio = crate::theme::contrast::ratio(colour, surface);
          println!("{cover:?} {name} {text} {ratio:.2}");
          assert!(
            ratio >= required,
            "cover {cover:?}: {text} on {name} is {ratio:.2}:1, {required}:1 required"
          );
        }
      }
    }
  }

  #[test]
  fn immersive_is_at_rest_once_the_fade_is_over_playing_or_paused() {
    for playing in [true, false] {
      let mut app = app();
      app.settings.theme_mode = crate::settings::ThemeMode::Immersive;
      app.playback.is_playing = playing;
      load(&mut app, "https://exemple.org/p.jpg");
      compute_blurs(&mut app);
      let t0 = Instant::now();
      app.sync_layers(t0);
      app.sync_layers(t0 + ms(999));
      assert!(app.visuals.layers_active(), "still fading");
      app.sync_layers(t0 + ms(1000));
      app.now = t0 + ms(1000);
      assert!(app.take_blur_jobs().is_empty(), "nothing left to compute");
      assert!(!app.visuals.layers_active(), "playing: {playing}");
      if !playing {
        assert!(!app.animation_needed(), "no frame requested while paused");
      }
    }
  }

  #[test]
  fn dark_mode_computes_nothing_for_the_immersive_backdrop() {
    let mut app = app();
    assert_eq!(app.settings.theme_mode, crate::settings::ThemeMode::Dark);
    let next = Track {
      id: Some("id2".into()),
      thumbnail: Some("https://exemple.org/q.jpg".into()),
      platform: Some("ytmusic".into()),
      ..Track::default()
    };
    app.player.queue = vec![track(), next];
    app.player.index = Some(0);
    load(&mut app, "https://exemple.org/p.jpg");
    load(&mut app, "https://exemple.org/q.jpg");
    assert!(app.immersive_bg_key().is_none());
    assert!(app.immersive_next_bg_key().is_none());
    assert!(app.wanted_blurs().is_empty());
    assert!(!app.wanted_images().contains(&ImageKey::new(
      "https://exemple.org/q.jpg",
      images::SIZE_CARD
    )));
    assert!(app.take_blur_jobs().is_empty());
    assert!(app.visuals.immersive_bg.current.is_none());
  }

  /// Immersive app showing the canvas of the first track, at rest at `t0`.
  fn immersive_at_rest(t0: Instant) -> App {
    let mut app = app();
    app.settings.theme_mode = crate::settings::ThemeMode::Immersive;
    load(&mut app, "https://exemple.org/p.jpg");
    compute_blurs(&mut app);
    app.sync_layers(t0);
    app.sync_layers(t0 + ms(1000));
    assert!(app.visuals.immersive_bg.current.is_some());
    app
  }

  #[test]
  fn a_track_without_cover_fades_to_the_plain_theme_background() {
    let t0 = Instant::now();
    let mut app = immersive_at_rest(t0);
    next_title(&mut app, None);
    app.sync_layers(t0 + ms(2000));
    let fade = app.visuals.immersive_bg.fade.as_ref().expect("fade out");
    assert!(fade.from.is_some());
    assert!(app.visuals.immersive_bg.current.is_none());
    app.sync_layers(t0 + ms(3000));
    assert!(!app.visuals.layers_active());
    assert!(app.take_blur_jobs().is_empty());
  }

  #[test]
  fn a_cover_that_never_arrives_ends_on_the_plain_background() {
    // The download failed: the image is never inserted.
    let t0 = Instant::now();
    let mut app = immersive_at_rest(t0);
    next_title(&mut app, Some("https://exemple.org/lost.jpg"));
    app.sync_layers(t0 + ms(2000));
    assert!(app.visuals.immersive_bg.current.is_some(), "bounded wait");
    let limit = t0 + ms(2000) + PENDING_LIMIT;
    app.sync_layers(limit);
    assert!(app.visuals.immersive_bg.current.is_none());
    app.sync_layers(limit + ms(1000));
    assert!(!app.visuals.layers_active(), "no endless wait");
    // First title of the session: nothing to wait for at all.
    let mut app = self::app();
    app.settings.theme_mode = crate::settings::ThemeMode::Immersive;
    app.sync_layers(t0);
    assert!(app.visuals.immersive_bg.current.is_none());
    assert!(!app.visuals.layers_active());
  }
}
