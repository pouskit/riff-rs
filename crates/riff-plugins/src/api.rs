//! Messages between plugins and the application.

use serde_json::Value;
use std::sync::mpsc::SyncSender;
use std::time::Duration;

/// Budget of an event (`on_ready`, `on_play`, `on_pause`, `on_trackchange`, `stop`).
pub const EVENT_BUDGET: Duration = Duration::from_millis(500);
/// Budget of `shuffle_pick`.
pub const PICK_BUDGET: Duration = Duration::from_secs(3);
/// Maximum wait for an application reply to `search`.
pub const SEARCH_WAIT: Duration = Duration::from_secs(10);
/// Maximum wait for an application reply to a state read (queue, favorites) or to `vibe`, answered on the spot.
pub const READ_WAIT: Duration = Duration::from_secs(1);
/// Consecutive failures before deactivation.
pub const MAX_FAILURES: u32 = 3;

/// Playback event sent to active plugins.
#[derive(Debug, Clone, PartialEq)]
pub enum PluginEvent {
  Ready,
  Play,
  Pause,
  /// Track sanitized by [`crate::track::sanitize`], or `null`.
  TrackChange(Value),
}

impl PluginEvent {
  /// Function called in the script.
  #[must_use]
  pub const fn function(&self) -> &'static str {
    match self {
      Self::Ready => "on_ready",
      Self::Play => "on_play",
      Self::Pause => "on_pause",
      Self::TrackChange(_) => "on_trackchange",
    }
  }
}

/// Type of a notification, as in `toast(message, type)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
  Info,
  Success,
  Warning,
  Error,
}

impl NotifyKind {
  /// Unknown value: `Info`.
  #[must_use]
  pub fn parse(value: &str) -> Self {
    match value {
      "success" => Self::Success,
      "warning" | "warn" => Self::Warning,
      "error" => Self::Error,
      _ => Self::Info,
    }
  }
}

/// Request from a plugin to the application.
#[derive(Debug, Clone, PartialEq)]
pub enum HostRequest {
  Track,
  IsPlaying,
  ShuffleOn,
  Queue,
  QueueIndex,
  QueueContext,
  /// Tracks already sanitized by [`crate::track::incoming`]. Reply: the tracks added.
  QueueAppend(Vec<Value>),
  Favorites,
  History,
  Search {
    query: String,
    limit: u32,
    platform: Option<String>,
  },
  /// `library`: the plugin holds that permission. Set by the host, never read from the body.
  Vibe {
    body: Value,
    library: bool,
  },
  Notify {
    message: String,
    kind: NotifyKind,
  },
  /// Sanitized text; the application masks it (`logging::redact`) before writing it.
  Log(String),
}

/// Reply from the application.
#[derive(Debug, Clone, PartialEq)]
pub enum HostResponse {
  Value(Value),
  Error(String),
}

/// Request from a plugin, with the reply channel when it expects one.
#[derive(Debug, Clone)]
pub struct HostCall {
  pub plugin: String,
  pub request: HostRequest,
  reply: Option<SyncSender<HostResponse>>,
}

impl HostCall {
  pub(crate) const fn new(
    plugin: String,
    request: HostRequest,
    reply: Option<SyncSender<HostResponse>>,
  ) -> Self {
    Self {
      plugin,
      request,
      reply,
    }
  }

  /// Replies. A stopped plugin, or one that no longer waits, blocks nothing.
  pub fn reply(&self, response: HostResponse) {
    if let Some(reply) = &self.reply {
      let _ = reply.try_send(response);
    }
  }
}

/// State change of a plugin, as seen by the application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lifecycle {
  /// Compiled, `on_ready` called.
  Started { file: String },
  /// Rejected at activation (syntax, unreadable state).
  Failed { file: String, reason: String },
  /// Error from a call; the plugin stays active.
  Error { file: String, message: String },
  /// Budget exceeded, 3 consecutive failures or panic: the engine is destroyed.
  Disabled { file: String, reason: String },
  /// Stop requested: `stop()` called, engine destroyed.
  Stopped { file: String },
}

impl Lifecycle {
  #[must_use]
  pub fn file(&self) -> &str {
    match self {
      Self::Started { file }
      | Self::Failed { file, .. }
      | Self::Error { file, .. }
      | Self::Disabled { file, .. }
      | Self::Stopped { file } => file,
    }
  }
}

/// What plugins send to the application, over a single channel.
#[derive(Debug, Clone)]
pub enum Outgoing {
  Call(HostCall),
  Lifecycle(Lifecycle),
}

/// Destination of plugin messages. Returns false if the application no longer receives anything.
/// Called from plugin threads: it must not block.
pub type Sink = std::sync::Arc<dyn Fn(Outgoing) -> bool + Send + Sync>;

/// Result of `shuffle_pick`: a track, `()` (no suggestion), or an error.
pub type PickResult = Result<Option<Value>, String>;
