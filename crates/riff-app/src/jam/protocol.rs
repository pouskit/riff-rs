//! Jam thread: frames, messages, broadcast tracks and sanitizing of received data.

use super::{MAX_ID_CHARS, MAX_NAME_CHARS, MAX_PARTICIPANTS, MAX_TEXT_CHARS, MAX_URL_CHARS};
use crate::audio_prefs::{Sound, is_default_preset};
use crate::stream::effective_platform;
use crate::user_data::{Track, is_youtube_id};
use riff_plugins::manifest::{is_invisible, is_layout_control};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u32 = 2;
/// Bound of a frame before admission.
pub const MAX_HELLO_FRAME: usize = 4 * 1024;
/// Bound of a frame after admission.
pub const MAX_FRAME: usize = 1 << 20;
/// Plateforme : longueur maximale.
const MAX_PLATFORM_CHARS: usize = 32;
const MAX_DURATION_SECS: f64 = 86_400.0;
/// Name of a participant who has none.
pub const DEFAULT_GUEST_NAME: &str = "Guest";

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
  #[error("empty frame")]
  Empty,
  #[error("frame of {0} bytes is over the limit")]
  TooLarge(usize),
  #[error("truncated frame")]
  Truncated,
  #[error("{0}")]
  Io(#[from] std::io::Error),
}

/// Reads a frame: big-endian `u32` length, then the body. `Ok(None)` on a clean end of stream between two
/// frames. An out-of-bounds length is rejected before any read of the body.
pub async fn read_frame<R>(reader: &mut R, max: usize) -> Result<Option<Vec<u8>>, FrameError>
where
  R: AsyncRead + Unpin + ?Sized,
{
  let mut header = [0u8; 4];
  let mut filled = 0;
  while filled < header.len() {
    let read = reader.read(&mut header[filled..]).await?;
    if read == 0 {
      return if filled == 0 {
        Ok(None)
      } else {
        Err(FrameError::Truncated)
      };
    }
    filled += read;
  }
  let len = u32::from_be_bytes(header) as usize;
  if len == 0 {
    return Err(FrameError::Empty);
  }
  if len > max {
    return Err(FrameError::TooLarge(len));
  }
  let mut body = Vec::new();
  let read = reader.take(len as u64).read_to_end(&mut body).await?;
  if read < len {
    return Err(FrameError::Truncated);
  }
  Ok(Some(body))
}

pub async fn write_frame<W>(writer: &mut W, body: &[u8]) -> Result<(), FrameError>
where
  W: AsyncWrite + Unpin + ?Sized,
{
  let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLarge(body.len()))?;
  writer.write_all(&len.to_be_bytes()).await?;
  writer.write_all(body).await?;
  writer.flush().await?;
  Ok(())
}

/// Message envelope: `{"v": 1, "t": "...", ...}`.
#[derive(Serialize)]
struct Envelope<'a, T> {
  v: u32,
  #[serde(flatten)]
  body: &'a T,
}

/// JSON body of a message, ready to be cloned to each recipient.
pub fn encode<T: Serialize>(message: &T) -> Result<Arc<[u8]>, serde_json::Error> {
  encode_versioned(message, PROTOCOL_VERSION)
}

/// Like [`encode`], with a chosen envelope version: the version refusal must stay readable by the peer.
pub fn encode_versioned<T: Serialize>(
  message: &T,
  version: u32,
) -> Result<Arc<[u8]>, serde_json::Error> {
  serde_json::to_vec(&Envelope {
    v: version,
    body: message,
  })
  .map(Arc::from)
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
  #[error("invalid json: {0}")]
  Json(#[from] serde_json::Error),
  #[error("protocol version {0}")]
  Version(u64),
}

/// Decodes a message; the version is checked before the body.
pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, DecodeError> {
  let value: serde_json::Value = serde_json::from_slice(body)?;
  let version = value
    .get("v")
    .and_then(serde_json::Value::as_u64)
    .unwrap_or(0);
  if version != u64::from(PROTOCOL_VERSION) {
    return Err(DecodeError::Version(version));
  }
  Ok(serde_json::from_value(value)?)
}

/// Limits the rate of received frames: more than `max` in a one-second window.
#[derive(Debug)]
pub struct RateLimit {
  max: u32,
  window_start: Option<Instant>,
  count: u32,
}

impl RateLimit {
  #[must_use]
  pub const fn new(max: u32) -> Self {
    Self {
      max,
      window_start: None,
      count: 0,
    }
  }

  /// Counts a frame; `false` if the limit is exceeded.
  pub fn allow(&mut self, now: Instant) -> bool {
    self.spend(1, now)
  }

  /// Counts `amount` (bytes); `false` if the limit is exceeded.
  pub fn spend(&mut self, amount: usize, now: Instant) -> bool {
    let amount = u32::try_from(amount).unwrap_or(u32::MAX);
    match self.window_start {
      Some(start) if now.saturating_duration_since(start) < Duration::from_secs(1) => {
        self.count = self.count.saturating_add(amount);
      }
      _ => {
        self.window_start = Some(now);
        self.count = amount;
      }
    }
    self.count <= self.max
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
  Room,
  Full,
  Version,
  /// The host removed this guest from the jam. An older Riff cannot read it and only sees the link close.
  Kicked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
  Joined,
  Left,
  Paused,
  Resumed,
  Added,
  ResolveFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
  LocalFile,
  QueueFull,
  TooMany,
  Invalid,
  UnknownEntry,
  Rate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
  ResolveFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
  Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Participant {
  pub id: u32,
  pub name: String,
  pub host: bool,
  /// Can answer a blind test. An older Riff does not say so: it only hears the extracts.
  #[serde(default)]
  pub blind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
  pub kind: NoticeKind,
  pub by: u32,
  pub name: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub count: Option<u32>,
}

/// Track as it travels: never a local path.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WireTrack {
  pub platform: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub artist: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub album: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub duration: Option<f64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub thumbnail: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cover: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub search_query: Option<String>,
  /// Video chosen for this track by who adds it, for this jam only. An older Riff ignores it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub video: Option<String>,
}

fn strip_controls(text: &str) -> String {
  text
    .chars()
    .filter(|c| !c.is_control() && !is_layout_control(*c))
    .collect()
}

/// Participants announced by the host, bounded and cleaned: a guest trusts nothing it receives.
#[must_use]
pub fn sanitized_participants(list: Vec<Participant>) -> Vec<Participant> {
  list
    .into_iter()
    .take(MAX_PARTICIPANTS)
    .map(|one| Participant {
      name: sanitize_name(&one.name),
      ..one
    })
    .collect()
}

impl Notice {
  /// Notice from the host, with bounded and cleaned texts.
  #[must_use]
  pub fn sanitized(self) -> Self {
    Self {
      name: sanitize_name(&self.name),
      title: clean_text(self.title, MAX_TEXT_CHARS),
      ..self
    }
  }
}

fn clean_text(text: Option<String>, max_chars: usize) -> Option<String> {
  let text: String = strip_controls(&text?).chars().take(max_chars).collect();
  (!text.is_empty()).then_some(text)
}

/// Host reachable only from the machine or the local network: refused, because the URL would be resolved on
/// each participant (SSRF, and core routes via `backend::local_url`).
fn is_internal_host(host: url::Host<&str>) -> bool {
  match host {
    url::Host::Domain(domain) => {
      let domain = domain.trim_end_matches('.').to_ascii_lowercase();
      domain == "localhost" || domain.ends_with(".localhost")
    }
    url::Host::Ipv4(ip) => is_internal_v4(ip),
    url::Host::Ipv6(ip) => {
      let segments = ip.segments();
      ip.is_loopback()
        || ip.is_unspecified()
        || segments[0] & 0xfe00 == 0xfc00
        || segments[0] & 0xffc0 == 0xfe80
        || ip.to_ipv4_mapped().is_some_and(is_internal_v4)
    }
  }
}

fn is_internal_v4(ip: std::net::Ipv4Addr) -> bool {
  ip.is_loopback() || ip.is_unspecified() || ip.is_private() || ip.is_link_local()
}

fn clean_url(url: Option<String>) -> Option<String> {
  url.filter(|url| {
    url.chars().count() <= MAX_URL_CHARS
      && !url.chars().any(char::is_control)
      && crate::backend::local_url(url) == *url
      && url::Url::parse(url).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https")
          && parsed.host().is_some_and(|host| !is_internal_host(host))
      })
  })
}

/// Cover from a peer: a safe URL on an image CDN of `COVER_HOSTS`, else dropped.
fn clean_cover(url: Option<String>) -> Option<String> {
  clean_url(url).and_then(|url| crate::images::peer_cover(&url))
}

/// Track link from a peer: https on a host of the `Service` list, else dropped.
fn clean_track_url(url: Option<String>) -> Option<String> {
  clean_url(url).and_then(|url| crate::images::service_url(&url))
}

impl WireTrack {
  /// `None` for a local file. The platform is computed with that of the sender's session, as
  /// `stream_info_query`: each participant resolves the track from the track's platform. A platform
  /// empty (neither on the track nor in the session) also gives `None`: the jam rule requires an explicit platform.
  #[must_use]
  pub fn from_track(track: &Track, session_platform: &str) -> Option<Self> {
    if track.is_local() {
      return None;
    }
    let platform = effective_platform(track, session_platform);
    if platform.is_empty() {
      return None;
    }
    Some(Self {
      platform,
      id: track.id.clone(),
      title: track.title.clone(),
      artist: track.artist.clone(),
      album: track.album.clone(),
      duration: track.duration,
      thumbnail: track.thumbnail.clone(),
      cover: track.cover.clone(),
      url: track.url.clone(),
      search_query: track.search_query.clone(),
      video: track.chosen_video().map(str::to_string),
    })
  }

  /// Track received from a peer, never trusted: `None` if it is unusable.
  #[must_use]
  pub fn sanitized(self) -> Option<Self> {
    let platform = strip_controls(&self.platform);
    if platform.is_empty() || platform.chars().count() > MAX_PLATFORM_CHARS || platform == "local" {
      return None;
    }
    let id = self
      .id
      .map(|id| strip_controls(&id))
      .filter(|id| !id.is_empty() && id.chars().count() <= MAX_ID_CHARS);
    let url = clean_track_url(self.url);
    let title = clean_text(self.title, MAX_TEXT_CHARS);
    if id.is_none() && url.is_none() && title.is_none() {
      return None;
    }
    Some(Self {
      platform,
      id,
      title,
      artist: clean_text(self.artist, MAX_TEXT_CHARS),
      album: clean_text(self.album, MAX_TEXT_CHARS),
      duration: self
        .duration
        .filter(|secs| secs.is_finite() && (0.0..=MAX_DURATION_SECS).contains(secs)),
      thumbnail: clean_cover(self.thumbnail),
      cover: clean_cover(self.cover),
      url,
      search_query: clean_text(self.search_query, MAX_TEXT_CHARS),
      video: self.video.filter(|id| is_youtube_id(id)),
    })
  }

  #[must_use]
  pub fn into_track(self) -> Track {
    Track {
      id: self.id,
      title: self.title,
      artist: self.artist,
      album: self.album,
      duration: self.duration,
      thumbnail: self.thumbnail,
      cover: self.cover,
      url: self.url,
      search_query: self.search_query,
      platform: Some(self.platform),
      jam_video: self.video,
      ..Track::default()
    }
  }
}

/// Displayed name: no control nor invisible character, `MAX_NAME_CHARS` at most, `Guest` if empty.
#[must_use]
pub fn sanitize_name(name: &str) -> String {
  let name: String = strip_controls(name.trim())
    .replace(is_invisible, "")
    .chars()
    .take(MAX_NAME_CHARS)
    .collect();
  let name = name.trim();
  if name.is_empty() {
    DEFAULT_GUEST_NAME.to_string()
  } else {
    name.to_string()
  }
}

/// Unique name among `taken`: suffix ` (2)`, ` (3)`… without exceeding `MAX_NAME_CHARS`.
#[must_use]
pub fn unique_name<'a>(name: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
  let is_taken = |candidate: &str| taken.clone().any(|other| other == candidate);
  if !is_taken(name) {
    return name.to_string();
  }
  (2u32..)
    .map(|n| {
      let suffix = format!(" ({n})");
      let keep = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
      let base: String = name.chars().take(keep).collect();
      format!("{base}{suffix}")
    })
    .find(|candidate| !is_taken(candidate))
    .unwrap_or_else(|| name.to_string())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
  pub uid: u64,
  pub by: u32,
  pub by_name: String,
  pub track: WireTrack,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QueueState {
  pub qv: u64,
  pub entries: Vec<Entry>,
}

impl QueueState {
  /// The queue fits in a frame, with a margin for the envelope and the other fields.
  #[must_use]
  pub fn fits_in_frame(&self) -> bool {
    encode(self).is_ok_and(|body| body.len() <= MAX_FRAME - 4096)
  }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Current {
  pub uid: Option<u64>,
  pub track: WireTrack,
  /// `track` is the hidden extract of a blind test. Said here, so that a guest who arrives mid-game masks it
  /// before anything reads it. An older Riff ignores it.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub blind: Option<Extract>,
}

/// Most extracts a blind test announces.
pub const MAX_EXTRACTS: u32 = 50;
/// Answers to an extract.
pub const BLIND_ANSWERS: usize = 4;

/// Extract `n` (from 1) of `total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extract {
  pub n: u32,
  pub total: u32,
}

impl Extract {
  #[must_use]
  pub const fn valid(self) -> bool {
    self.n >= 1 && self.n <= self.total && self.total <= MAX_EXTRACTS
  }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlindChoice {
  pub title: String,
  pub artist: String,
}

/// Line of the ranking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlindScore {
  pub id: u32,
  pub name: String,
  pub score: u32,
  /// Of the last extract.
  pub gained: u32,
}

/// Blind test, led by the host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BlindWire {
  Round {
    n: u32,
    total: u32,
    start_ms: u64,
    choices: Vec<BlindChoice>,
  },
  Answered {
    ids: Vec<u32>,
  },
  Reveal {
    n: u32,
    correct: u32,
    cover: Option<String>,
    scores: Vec<BlindScore>,
    /// Video of the next extract, for its stream to be ready.
    next: Option<String>,
  },
  End {
    scores: Vec<BlindScore>,
  },
  /// Unknown kind: ignored.
  #[serde(other)]
  Unknown,
}

fn clean_scores(scores: Vec<BlindScore>) -> Vec<BlindScore> {
  scores
    .into_iter()
    .take(MAX_PARTICIPANTS)
    .map(|one| BlindScore {
      name: sanitize_name(&one.name),
      ..one
    })
    .collect()
}

impl BlindWire {
  /// Message from the host, never trusted: `None` if it is unusable.
  #[must_use]
  pub fn sanitized(self) -> Option<Self> {
    Some(match self {
      Self::Round {
        n,
        total,
        start_ms,
        choices,
      } => {
        if !(Extract { n, total }).valid() || choices.len() != BLIND_ANSWERS {
          return None;
        }
        let choices = choices
          .into_iter()
          .map(|choice| {
            Some(BlindChoice {
              title: clean_text(Some(choice.title), MAX_TEXT_CHARS)?,
              artist: clean_text(Some(choice.artist), MAX_TEXT_CHARS).unwrap_or_default(),
            })
          })
          .collect::<Option<Vec<_>>>()?;
        Self::Round {
          n,
          total,
          start_ms: start_ms.min(MAX_DURATION_SECS as u64 * 1000),
          choices,
        }
      }
      Self::Answered { mut ids } => {
        ids.truncate(MAX_PARTICIPANTS);
        Self::Answered { ids }
      }
      Self::Reveal {
        n,
        correct,
        cover,
        scores,
        next,
      } => {
        if correct as usize >= BLIND_ANSWERS {
          return None;
        }
        Self::Reveal {
          n,
          correct,
          cover: clean_cover(cover),
          scores: clean_scores(scores),
          next: next.filter(|id| is_youtube_id(id)),
        }
      }
      Self::End { scores } => Self::End {
        scores: clean_scores(scores),
      },
      Self::Unknown => return None,
    })
  }
}

/// Shared effects for the whole jam: those that change the sound or the scrolling. Volume, equalizer, HQ and
/// normalisation restent personnels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JamSound {
  pub speed: f32,
  pub speed_pitch: f32,
  pub pitch: f32,
  pub reverb: f32,
  pub distortion: f32,
  pub echo: f32,
}

impl Default for JamSound {
  fn default() -> Self {
    Self::from_sound(&Sound::default())
  }
}

impl JamSound {
  #[must_use]
  pub const fn from_sound(sound: &Sound) -> Self {
    Self {
      speed: sound.speed,
      speed_pitch: sound.speed_pitch,
      pitch: sound.pitch,
      reverb: sound.reverb,
      distortion: sound.distortion,
      echo: sound.echo,
    }
  }

  /// `base` whose shared fields are replaced; the rest (volume, equalizer) is kept.
  #[must_use]
  pub const fn apply_to(self, mut base: Sound) -> Sound {
    base.speed = self.speed;
    base.speed_pitch = self.speed_pitch;
    base.pitch = self.pitch;
    base.reverb = self.reverb;
    base.distortion = self.distortion;
    base.echo = self.echo;
    base
  }

  /// Values received from a peer: bounded like the sliders, a non-finite value takes the default back.
  #[must_use]
  pub fn sanitized(self) -> Self {
    Self::from_sound(&self.apply_to(Sound::default()).clamped())
  }

  /// Position flow factor, that of the engine: pitch also changes the speed.
  #[must_use]
  pub fn rate(self) -> f64 {
    let rate = self
      .apply_to(Sound::default())
      .to_engine()
      .tempo()
      .speed_factor();
    if rate.is_finite() {
      rate.max(MIN_RATE)
    } else {
      1.0
    }
  }
}

/// Smallest speed factor accepted in position computations (safeguard, the sliders go down to 0.25).
const MIN_RATE: f64 = 0.05;
/// Acknowledgements carried by a state: one per participant, host excluded.
const MAX_ACKS: usize = MAX_PARTICIPANTS;

/// Jam effects as the host applied them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedSound {
  /// Host counter, +1 at each change.
  pub sv: u64,
  /// Participant who set the effects.
  pub by: u32,
  /// Smooth transition requested by the author.
  pub smooth: bool,
  /// Default preset that produced these values.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub preset: Option<String>,
  pub sound: JamSound,
  /// Last `Sound` command id applied for each participant.
  pub acks: Vec<(u32, u64)>,
}

impl SharedSound {
  /// State received from the host, never trusted: bounded values, known preset, acknowledgements in a bounded number.
  #[must_use]
  pub fn sanitized(mut self) -> Self {
    self.sound = self.sound.sanitized();
    self.preset = self.preset.filter(|id| is_default_preset(id));
    self.acks.truncate(MAX_ACKS);
    self
  }

  /// Last acknowledgement of `participant`.
  #[must_use]
  pub fn ack_of(&self, participant: u32) -> Option<u64> {
    self
      .acks
      .iter()
      .find(|(id, _)| *id == participant)
      .map(|(_, ack)| *ack)
  }

  /// Records that the command `id` of `participant` is applied.
  pub fn acknowledge(&mut self, participant: u32, id: u64) {
    self.acks.retain(|(who, _)| *who != participant);
    self.acks.push((participant, id));
    if self.acks.len() > MAX_ACKS {
      self.acks.remove(0);
    }
  }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaybackState {
  pub pv: u64,
  pub current: Option<Current>,
  pub start: u64,
  pub seek: u64,
  pub playing: bool,
  pub pos_ms: u64,
  pub at_ms: u64,
  pub shuffle: bool,
  pub repeat: bool,
  pub fade: bool,
  #[serde(default)]
  pub sound: SharedSound,
}

/// Command from a participant, applied by the host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
  Play,
  Pause,
  Seek {
    pos_ms: u64,
  },
  Next {
    from: Option<u64>,
  },
  Prev {
    from: Option<u64>,
  },
  Add {
    tracks: Vec<WireTrack>,
    next: bool,
  },
  PlayNow {
    tracks: Vec<WireTrack>,
  },
  PlayEntry {
    uid: u64,
  },
  Remove {
    uids: Vec<u64>,
  },
  Move {
    uid: u64,
    to: u32,
  },
  /// Sent by the versions up to 1.0.0, without effect since.
  Clear,
  Shuffle {
    on: bool,
  },
  Repeat {
    on: bool,
  },
  /// Shared effects. `preset` is kept only if it is a default preset.
  Sound {
    sound: JamSound,
    #[serde(default)]
    smooth: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset: Option<String>,
  },
}

impl Op {
  /// Starts another track.
  #[must_use]
  pub const fn starts_track(&self) -> bool {
    matches!(
      self,
      Self::Next { .. } | Self::Prev { .. } | Self::PlayNow { .. } | Self::PlayEntry { .. }
    )
  }
}

/// Messages from the guest to the host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ClientMsg {
  Hello {
    room: String,
    name: String,
    app: String,
    #[serde(default)]
    blind: bool,
  },
  /// Answer to extract `n`, `ms` after its first sound was heard.
  Answer {
    n: u32,
    choice: u32,
    ms: u64,
  },
  Cmd {
    id: u64,
    op: Op,
  },
  Report {
    kind: ReportKind,
    uid: u64,
  },
  Ping {
    t0: u64,
  },
  Bye,
  /// Unknown type: ignored (backward compatibility).
  #[serde(other)]
  Unknown,
}

/// Messages from the host to the guest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum HostMsg {
  Welcome {
    you: u32,
    host_ms: u64,
    participants: Vec<Participant>,
    queue: QueueState,
    playback: PlaybackState,
  },
  Refused {
    reason: Refusal,
  },
  Queue(QueueState),
  Playback(PlaybackState),
  Participants {
    list: Vec<Participant>,
  },
  Notice(Notice),
  Blind(BlindWire),
  Rejected {
    id: u64,
    reason: RejectReason,
  },
  Pong {
    t0: u64,
    t1: u64,
  },
  End {
    reason: EndReason,
  },
  /// Unknown type: ignored (backward compatibility).
  #[serde(other)]
  Unknown,
}
