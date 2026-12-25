//! Port of `src/main/discord.js`: Discord Rich Presence over the local IPC (named pipe `discord-ipc-N`).
//! Client written by hand rather than with the `discord-rich-presence` crate: that one does blocking reads without a possible timeout
//! (the thread got stuck when Discord did not answer the handshake) and ignores the responses.

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until, timeout};

/// Public identifier of the Riff Discord application (overridable with `RIFF_DISCORD_CLIENT_ID`).
const CLIENT_ID: &str = "1520100510877749358";
const RECONNECT_DELAY: Duration = Duration::from_secs(15);
const RESTART_DELAY: Duration = Duration::from_millis(600);
/// Discord takes a moment to release the pipe after a close (`isDestroying` in the original: 500 ms).
const SETTLE_DELAY: Duration = Duration::from_millis(500);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FRAME: usize = 1 << 20;

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

#[cfg(windows)]
type Conn = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(not(windows))]
type Conn = tokio::net::UnixStream;

#[derive(Debug, PartialEq)]
enum Msg {
  Update(Value),
  Clear,
  SetEnabled(bool),
  Reconnect,
}

impl Msg {
  /// `Update` or `Clear`: only the last of a run counts.
  fn is_activity(&self) -> bool {
    matches!(self, Self::Update(_) | Self::Clear)
  }
}

/// `first` then the messages already queued, in order. A run of `Update`/`Clear` reduces to the last one:
/// Discord rate-limits `SET_ACTIVITY` and only the final state matters. `SetEnabled` and `Reconnect` keep their place.
fn coalesce(first: Msg, rx: &mut mpsc::UnboundedReceiver<Msg>) -> Vec<Msg> {
  let mut batch = vec![first];
  while let Ok(next) = rx.try_recv() {
    match batch.last_mut() {
      Some(last) if last.is_activity() && next.is_activity() => *last = next,
      _ => batch.push(next),
    }
  }
  batch
}

struct Handle {
  tx: mpsc::UnboundedSender<Msg>,
  enabled: Arc<AtomicBool>,
  connected: Arc<AtomicBool>,
}

impl Handle {
  fn set_enabled(&self, enabled: bool) {
    self.enabled.store(enabled, Ordering::SeqCst);
    let _ = self.tx.send(Msg::SetEnabled(enabled));
  }
}

/// Opens the pipe of Discord and shakes hands. Replaced in tests: they never reach a real Discord.
type Dial = Box<dyn Fn() -> BoxFuture<'static, Option<(Conn, String)>> + Send + Sync>;

static HANDLE: OnceLock<Handle> = OnceLock::new();

/// Starts the task and attempts the first connection (equivalent of `initRPC()` in `createWindow`).
/// Starts the client. `spawn` runs the background task on the application runtime.
/// `enabled` is the setting at startup: off, Discord is not contacted until [`set_enabled`].
pub fn init(enabled: bool, spawn: impl FnOnce(BoxFuture<'static, ()>)) {
  HANDLE.get_or_init(|| {
    let dial: Dial = Box::new(|| {
      async {
        let id = std::env::var("RIFF_DISCORD_CLIENT_ID").unwrap_or_else(|_| CLIENT_ID.to_string());
        handshake(&id).await
      }
      .boxed()
    });
    start(enabled, dial, spawn)
  });
}

fn start(enabled: bool, dial: Dial, spawn: impl FnOnce(BoxFuture<'static, ()>)) -> Handle {
  let (tx, rx) = mpsc::unbounded_channel();
  let enabled = Arc::new(AtomicBool::new(enabled));
  let connected = Arc::new(AtomicBool::new(false));
  let worker = Worker {
    dial,
    enabled: enabled.clone(),
    connected: connected.clone(),
    conn: None,
    last_track: None,
    retry_at: None,
    destroyed_at: None,
  };
  spawn(worker.run(rx).boxed());
  Handle {
    tx,
    enabled,
    connected,
  }
}

fn send(msg: Msg) {
  if let Some(h) = HANDLE.get() {
    let _ = h.tx.send(msg);
  }
}

pub fn update(track_info: Value) {
  if track_info.is_object() {
    send(Msg::Update(track_info));
  }
}

pub fn clear() {
  send(Msg::Clear);
}

pub fn set_enabled(enabled: bool) {
  if let Some(h) = HANDLE.get() {
    h.set_enabled(enabled);
  }
}

pub fn get_enabled() -> bool {
  HANDLE
    .get()
    .map(|h| h.enabled.load(Ordering::SeqCst))
    .unwrap_or(true)
}

pub fn get_connected() -> bool {
  HANDLE
    .get()
    .map(|h| h.connected.load(Ordering::SeqCst))
    .unwrap_or(false)
}

pub fn reconnect() {
  send(Msg::Reconnect);
}

#[cfg(windows)]
async fn open_pipe() -> Option<Conn> {
  use tokio::net::windows::named_pipe::ClientOptions;
  for i in 0..10 {
    if let Ok(c) = ClientOptions::new().open(format!(r"\\.\pipe\discord-ipc-{i}")) {
      return Some(c);
    }
  }
  None
}

/// Folders where Discord may open its channel: that of the session on Linux, the temporary one on macOS.
#[cfg(not(windows))]
fn channel_dirs(var: impl Fn(&str) -> Option<String>) -> Vec<String> {
  let mut dirs: Vec<String> = Vec::new();
  for dir in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
    .into_iter()
    .filter_map(var)
    .chain(["/tmp".to_string()])
  {
    let dir = dir.trim_end_matches('/').to_string();
    if !dir.is_empty() && !dirs.contains(&dir) {
      dirs.push(dir);
    }
  }
  dirs
}

#[cfg(not(windows))]
async fn open_pipe() -> Option<Conn> {
  for dir in channel_dirs(|name| std::env::var(name).ok()) {
    for i in 0..10 {
      if let Ok(c) = Conn::connect(format!("{dir}/discord-ipc-{i}")).await {
        return Some(c);
      }
    }
  }
  None
}

async fn write_frame(c: &mut Conn, op: u32, data: &Value) -> io::Result<()> {
  let body = data.to_string();
  let mut buf = Vec::with_capacity(8 + body.len());
  buf.extend_from_slice(&op.to_le_bytes());
  buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
  buf.extend_from_slice(body.as_bytes());
  timeout(IO_TIMEOUT, c.write_all(&buf))
    .await
    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

async fn read_frame(c: &mut Conn) -> io::Result<(u32, Value)> {
  timeout(IO_TIMEOUT, async {
    let mut head = [0u8; 8];
    c.read_exact(&mut head).await?;
    let op = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if len > MAX_FRAME {
      return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut body = vec![0u8; len];
    c.read_exact(&mut body).await?;
    let data =
      serde_json::from_slice(&body).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    Ok((op, data))
  })
  .await
  .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

/// Next response, answering PINGs. `None` if Discord closes or if I/O fails.
async fn read_reply(c: &mut Conn) -> Option<Value> {
  loop {
    let (op, data) = read_frame(c).await.ok()?;
    match op {
      OP_CLOSE => return None,
      OP_PING => write_frame(c, OP_PONG, &data).await.ok()?,
      _ => return Some(data),
    }
  }
}

/// Handles frames received outside a request (completes a split frame). `false` if the connection must be closed.
async fn handle_idle_bytes(c: &mut Conn, mut data: Vec<u8>) -> bool {
  while !data.is_empty() {
    let Ok(missing) = missing_for_header(&data, c).await else {
      return false;
    };
    data.extend_from_slice(&missing);
    let len = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    if len > MAX_FRAME {
      return false;
    }
    if data.len() < 8 + len {
      let mut rest = vec![0u8; 8 + len - data.len()];
      match timeout(IO_TIMEOUT, c.read_exact(&mut rest)).await {
        Ok(Ok(_)) => data.extend_from_slice(&rest),
        _ => return false,
      }
    }
    let op = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let body: Vec<u8> = data.drain(..8 + len).skip(8).collect();
    match op {
      OP_CLOSE => return false,
      OP_PING => {
        let Ok(v) = serde_json::from_slice::<Value>(&body) else {
          return false;
        };
        if write_frame(c, OP_PONG, &v).await.is_err() {
          return false;
        }
      }
      _ => {}
    }
  }
  true
}

/// Bytes missing to have a complete 8-byte header.
async fn missing_for_header(data: &[u8], c: &mut Conn) -> io::Result<Vec<u8>> {
  if data.len() >= 8 {
    return Ok(Vec::new());
  }
  let mut rest = vec![0u8; 8 - data.len()];
  timeout(IO_TIMEOUT, c.read_exact(&mut rest))
    .await
    .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
  Ok(rest)
}

/// Opens the pipe, does the handshake and waits for `READY`.
async fn handshake(client_id: &str) -> Option<(Conn, String)> {
  let mut c = open_pipe().await?;
  let hello = json!({ "v": 1, "client_id": client_id });
  write_frame(&mut c, OP_HANDSHAKE, &hello).await.ok()?;
  let reply = read_reply(&mut c).await?;
  if reply.get("evt").and_then(Value::as_str) != Some("READY") {
    return None;
  }
  let name = reply
    .pointer("/data/user/username")
    .and_then(Value::as_str)
    .unwrap_or("unknown")
    .to_string();
  Some((c, name))
}

/// `SET_ACTIVITY` (activity `null` = clear). `None` if the connection is lost, `Some(accepted)` otherwise.
async fn set_activity(c: &mut Conn, activity: Value) -> Option<bool> {
  let nonce = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_nanos())
    .unwrap_or(0);
  let payload = json!({
    "cmd": "SET_ACTIVITY",
    "args": { "pid": std::process::id(), "activity": activity },
    "nonce": format!("{nonce:x}"),
  });
  write_frame(c, OP_FRAME, &payload).await.ok()?;
  let reply = read_reply(c).await?;
  Some(reply.get("evt").and_then(Value::as_str) != Some("ERROR"))
}

/// Sends the activity with `status_display_type`, then without it if Discord refuses it. `false` if the connection is lost.
async fn push_track(c: &mut Conn, info: &Value) -> bool {
  let p = Params::from(info);
  match set_activity(c, p.activity(true)).await {
    None => false,
    Some(true) => true,
    Some(false) if p.display_type.is_none() => {
      tracing::warn!("[Discord RPC] SET_ACTIVITY rejected by Discord");
      true
    }
    Some(false) => match set_activity(c, p.activity(false)).await {
      None => false,
      Some(true) => true,
      Some(false) => {
        tracing::warn!("[Discord RPC] SET_ACTIVITY rejected by Discord");
        true
      }
    },
  }
}

struct Worker {
  dial: Dial,
  enabled: Arc<AtomicBool>,
  connected: Arc<AtomicBool>,
  conn: Option<Conn>,
  last_track: Option<Value>,
  retry_at: Option<Instant>,
  destroyed_at: Option<Instant>,
}

impl Worker {
  async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Msg>) {
    if self.is_enabled() {
      self.connect().await;
    }
    loop {
      let retry = self.retry_at;
      tokio::select! {
        msg = rx.recv() => match msg {
          Some(m) => {
            for m in coalesce(m, &mut rx) {
              self.handle(m).await;
            }
          }
          None => break,
        },
        _ = sleep_until(retry.unwrap_or_else(Instant::now)), if retry.is_some() => {
          self.retry_at = None;
          if self.is_enabled() && self.conn.is_none() {
            self.connect().await;
          }
        }
        _ = async {
          match self.conn.as_ref() {
            Some(c) => { let _ = c.readable().await; }
            None => std::future::pending::<()>().await,
          }
        } => self.on_incoming().await,
      }
    }
  }

  fn is_enabled(&self) -> bool {
    self.enabled.load(Ordering::SeqCst)
  }

  async fn handle(&mut self, msg: Msg) {
    match msg {
      Msg::Update(info) => {
        self.last_track = Some(info);
        if !self.is_enabled() {
          return;
        }
        if self.conn.is_some() {
          self.apply_last_track().await;
        } else if self.retry_at.is_none() {
          self.connect().await;
        }
      }
      Msg::Clear => {
        self.last_track = None;
        self.clear_activity().await;
      }
      Msg::SetEnabled(true) => {
        if self.conn.is_none() {
          self.retry_at = None;
          self.connect().await;
        } else {
          self.apply_last_track().await;
        }
      }
      Msg::SetEnabled(false) => {
        self.clear_activity().await;
        self.destroy_conn().await;
      }
      Msg::Reconnect => {
        self.destroy_conn().await;
        tokio::time::sleep(RESTART_DELAY).await;
        self.connect().await;
      }
    }
  }

  /// Data or close received outside a request: PING, close (`disconnected` event of the original).
  async fn on_incoming(&mut self) {
    let Some(c) = self.conn.as_mut() else {
      return;
    };
    // `readable()` can wake up wrongly: `try_read` settles it (WouldBlock = false alarm).
    let mut buf = [0u8; 4096];
    let alive = match c.try_read(&mut buf) {
      Err(e) if e.kind() == io::ErrorKind::WouldBlock => true,
      Ok(0) | Err(_) => false,
      Ok(n) => handle_idle_bytes(c, buf[..n].to_vec()).await,
    };
    if !alive {
      tracing::info!("[Discord RPC] Disconnected");
      self.connection_lost();
    }
  }

  async fn connect(&mut self) {
    if let Some(t) = self.destroyed_at.take() {
      tokio::time::sleep(SETTLE_DELAY.saturating_sub(t.elapsed())).await;
    }
    match timeout(IO_TIMEOUT * 2, (self.dial)()).await {
      Ok(Some((conn, _user))) => {
        // Never the account name: the log can be shared.
        tracing::info!("[Discord RPC] Connected");
        self.conn = Some(conn);
        self.connected.store(true, Ordering::SeqCst);
        if self.is_enabled() {
          self.apply_last_track().await;
        }
      }
      _ => {
        tracing::info!("[Discord RPC] Could not connect");
        self.connection_lost();
      }
    }
  }

  /// Equivalent of the `disconnected` event / of a login failure: retry in 15 s.
  fn connection_lost(&mut self) {
    self.conn = None;
    self.connected.store(false, Ordering::SeqCst);
    if self.is_enabled() && self.retry_at.is_none() {
      self.retry_at = Some(Instant::now() + RECONNECT_DELAY);
    }
  }

  /// Clean close (`CLOSE` frame): without it Discord stops answering the next handshake.
  async fn destroy_conn(&mut self) {
    self.retry_at = None;
    if let Some(mut c) = self.conn.take() {
      let _ = write_frame(&mut c, OP_CLOSE, &json!({})).await;
      self.destroyed_at = Some(Instant::now());
    }
    self.connected.store(false, Ordering::SeqCst);
  }

  async fn clear_activity(&mut self) {
    let Some(c) = self.conn.as_mut() else {
      return;
    };
    if set_activity(c, Value::Null).await.is_none() {
      self.connection_lost();
    }
  }

  async fn apply_last_track(&mut self) {
    let (Some(info), Some(c)) = (self.last_track.as_ref(), self.conn.as_mut()) else {
      return;
    };
    if !push_track(c, info).await {
      self.connection_lost();
    }
  }
}

/// Status line of the compact profile (`statusDisplay`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
  /// "Listening to Riff", `state` = `by <artist>`.
  Riff,
  Artist,
  Track,
  /// `details` = `<track> - <artist>`.
  TrackArtist,
  /// `state` = the line being sung (`line`), the artist without one.
  Lyrics,
}

struct Params {
  details: String,
  state: String,
  thumbnail: String,
  /// Text on hover over the cover: the album.
  large_text: Option<String>,
  url: Option<String>,
  /// Riff repository: second button, `https` only.
  repo_url: Option<String>,
  /// Invitation page of the jam: takes the place of the repository button, Discord takes two.
  jam_url: Option<String>,
  start: i64,
  duration: i64,
  /// `status_display_type`: 1 = `state`, 2 = `details`; `None` = application name.
  display_type: Option<u8>,
  paused: bool,
}

impl Params {
  fn from(info: &Value) -> Self {
    let text = |key: &str, default: &str| -> String {
      info
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_string()
    };
    let status = match info.get("statusDisplay").and_then(Value::as_str) {
      Some("riff") => Status::Riff,
      Some("track") => Status::Track,
      Some("track-artist") => Status::TrackArtist,
      Some("lyrics") => Status::Lyrics,
      _ => Status::Artist,
    };
    let paused = info.get("paused").and_then(Value::as_bool) == Some(true);
    let title = text("title", "Unknown Track");
    let artist = text("artist", "Unknown Artist");
    let details = match status {
      Status::TrackArtist => format!("{title} - {artist}"),
      _ => title,
    };
    let mut state = match status {
      Status::Riff => format!("by {artist}"),
      Status::Lyrics if !paused => text("line", &artist),
      _ => artist,
    };
    if paused {
      state = format!("{state} · {}", text("pausedLabel", "Paused"));
    }
    let display_type = match status {
      Status::Riff => None,
      Status::Artist | Status::Lyrics => Some(1),
      Status::Track | Status::TrackArtist => Some(2),
    };
    let now = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .map(|d| d.as_secs() as i64)
      .unwrap_or(0);
    let start = info
      .get("startTimestamp")
      .and_then(Value::as_f64)
      .filter(|v| *v != 0.0)
      .map(|v| v as i64)
      .unwrap_or(now);
    let duration = info
      .get("duration")
      .and_then(Value::as_f64)
      .filter(|v| *v > 0.0)
      .map(|v| v.floor() as i64)
      .unwrap_or(0);
    let https_url = |key: &str| {
      info
        .get(key)
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("https://") && u.len() <= 512)
        .map(str::to_string)
    };
    let url = https_url("url");
    let repo_url = https_url("repoUrl");
    let jam_url = https_url("jamUrl");
    let large_text = info
      .get("album")
      .and_then(Value::as_str)
      .filter(|album| !album.trim().is_empty())
      .map(clean);
    Params {
      details: clean(&details),
      state: clean(&state),
      thumbnail: text("thumbnail", ""),
      large_text,
      url,
      repo_url,
      jam_url,
      start,
      duration,
      display_type,
      paused,
    }
  }

  /// `activity` object of the protocol (type 2 = "Listening"). When paused, no timing.
  fn activity(&self, with_display: bool) -> Value {
    let mut a = json!({
      "type": 2,
      "details": self.details,
      "state": self.state,
      "instance": false,
    });
    // Start and end draw a progress bar; without a duration, the elapsed time.
    let timestamps = (!self.paused).then(|| {
      if self.duration > 0 {
        json!({ "start": self.start, "end": self.start + self.duration })
      } else {
        json!({ "start": self.start })
      }
    });
    if let Some(timestamps) = timestamps {
      a["timestamps"] = timestamps;
    }
    if !self.thumbnail.is_empty() {
      a["assets"] = json!({ "large_image": self.thumbnail });
      if let Some(album) = &self.large_text {
        a["assets"]["large_text"] = json!(album);
      }
    }
    let second = match &self.jam_url {
      Some(_) => ("Join the Jam", &self.jam_url),
      None => ("Riff", &self.repo_url),
    };
    let buttons: Vec<Value> = [("Listen", &self.url), second]
      .into_iter()
      .filter_map(|(label, url)| {
        url
          .as_ref()
          .map(|url| json!({ "label": label, "url": url }))
      })
      .collect();
    if !buttons.is_empty() {
      a["buttons"] = Value::Array(buttons);
    }
    if with_display && let Some(kind) = self.display_type {
      a["status_display_type"] = json!(kind);
    }
    a
  }
}

/// `substring(0, 128).padEnd(2, ' ')`: Discord rejects fields shorter than 2 characters.
fn clean(s: &str) -> String {
  let mut out: String = s.chars().take(128).collect();
  while out.chars().count() < 2 {
    out.push(' ');
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::atomic::AtomicUsize;

  #[cfg(not(windows))]
  #[test]
  fn the_channel_is_searched_where_discord_opens_it() {
    let dirs = |set: &[(&str, &str)]| {
      channel_dirs(|name| {
        let found = set.iter().find(|(key, _)| *key == name)?;
        Some(found.1.to_string())
      })
    };
    // macOS: no `XDG_RUNTIME_DIR`, a temporary folder per user.
    assert_eq!(
      dirs(&[("TMPDIR", "/var/folders/x/T/")]),
      ["/var/folders/x/T", "/tmp"]
    );
    assert_eq!(
      dirs(&[("XDG_RUNTIME_DIR", "/run/user/1000"), ("TMPDIR", "")]),
      ["/run/user/1000", "/tmp"]
    );
    assert_eq!(dirs(&[("TMPDIR", "/tmp/")]), ["/tmp"]);
  }

  #[test]
  fn clean_pads_and_truncates() {
    assert_eq!(clean("a"), "a ");
    assert_eq!(clean(""), "  ");
    assert_eq!(clean(&"x".repeat(200)).chars().count(), 128);
  }

  #[test]
  fn params_defaults_and_url_rules() {
    let p = Params::from(&json!({ "url": "http://x", "statusDisplay": "riff", "artist": "A" }));
    assert_eq!(p.details, "Unknown Track");
    assert_eq!(p.state, "by A");
    assert!(p.url.is_none());
    let p = Params::from(&json!({ "url": "https://x", "duration": 215.9, "startTimestamp": 1000 }));
    assert_eq!(p.url.as_deref(), Some("https://x"));
    assert_eq!((p.start, p.duration), (1000, 215));
    assert_eq!(p.state, "Unknown Artist");
    assert_eq!(p.display_type, Some(1), "no mode: the artist");
  }

  #[test]
  fn activity_shape_matches_original() {
    let p = Params::from(&json!({
      "title": "T", "artist": "Art", "duration": 100, "startTimestamp": 50,
      "thumbnail": "https://i/x.jpg", "url": "https://u"
    }));
    let a = p.activity(true);
    assert_eq!(a["type"], 2);
    assert_eq!(a["timestamps"], json!({ "start": 50, "end": 150 }));
    assert_eq!(a["status_display_type"], 1);
    assert_eq!(a["buttons"][0]["label"], "Listen");
    assert_eq!(a["assets"]["large_image"], "https://i/x.jpg");
    assert!(p.activity(false).get("status_display_type").is_none());
  }

  #[test]
  fn the_jam_button_takes_the_place_of_the_repository_button() {
    let repo = "https://github.com/o/r";
    let jam = "https://page.example/jam/#K7Q-M2X";
    let a = activity_of(json!({ "url": "https://u", "repoUrl": repo, "jamUrl": jam }));
    assert_eq!(
      a["buttons"],
      json!([
        { "label": "Listen", "url": "https://u" },
        { "label": "Join the Jam", "url": jam },
      ])
    );
    let a = activity_of(json!({ "repoUrl": repo, "jamUrl": jam }));
    assert_eq!(
      a["buttons"],
      json!([{ "label": "Join the Jam", "url": jam }])
    );
    let long = format!("https://page.example/{}", "a".repeat(512));
    for bad in ["http://page.example/", "riff://jam/K7Q-M2X", long.as_str()] {
      let a = activity_of(json!({ "repoUrl": repo, "jamUrl": bad }));
      assert_eq!(a["buttons"], json!([{ "label": "Riff", "url": repo }]));
    }
  }

  #[test]
  fn the_repository_button_follows_the_listen_button() {
    let both = activity_of(json!({ "url": "https://u", "repoUrl": "https://github.com/o/r" }));
    assert_eq!(
      both["buttons"],
      json!([
        { "label": "Listen", "url": "https://u" },
        { "label": "Riff", "url": "https://github.com/o/r" },
      ])
    );
    let local = activity_of(json!({ "repoUrl": "https://github.com/o/r" }));
    assert_eq!(
      local["buttons"],
      json!([{ "label": "Riff", "url": "https://github.com/o/r" }]),
      "no address: Riff only"
    );
    assert!(activity_of(json!({})).get("buttons").is_none());
  }

  #[test]
  fn the_repository_button_needs_https_and_a_short_url() {
    for url in [
      json!("http://github.com/o/r"),
      json!(""),
      json!(42),
      json!(format!("https://github.com/{}", "x".repeat(512))),
    ] {
      let a = activity_of(json!({ "repoUrl": url }));
      assert!(a.get("buttons").is_none(), "{url}");
    }
    let a = activity_of(json!({ "url": "https://u", "repoUrl": "http://x" }));
    assert_eq!(a["buttons"].as_array().map(Vec::len), Some(1));
  }

  fn activity_of(info: Value) -> Value {
    let mut info = info;
    for (key, value) in [("title", "Song"), ("artist", "Art")] {
      if info.get(key).is_none() {
        info[key] = json!(value);
      }
    }
    Params::from(&info).activity(true)
  }

  #[test]
  fn the_riff_status_keeps_the_app_name() {
    let a = activity_of(json!({ "statusDisplay": "riff" }));
    assert_eq!(
      (&a["details"], &a["state"]),
      (&json!("Song"), &json!("by Art"))
    );
    assert!(a.get("status_display_type").is_none());
  }

  #[test]
  fn the_artist_status_shows_the_state() {
    let a = activity_of(json!({ "statusDisplay": "artist" }));
    assert_eq!(
      (&a["details"], &a["state"]),
      (&json!("Song"), &json!("Art"))
    );
    assert_eq!(a["status_display_type"], 1);
  }

  #[test]
  fn the_track_status_shows_the_details() {
    let a = activity_of(json!({ "statusDisplay": "track" }));
    assert_eq!(
      (&a["details"], &a["state"]),
      (&json!("Song"), &json!("Art"))
    );
    assert_eq!(a["status_display_type"], 2);
  }

  #[test]
  fn the_track_artist_status_joins_title_and_artist_in_the_details() {
    let a = activity_of(json!({ "statusDisplay": "track-artist" }));
    assert_eq!(
      (&a["details"], &a["state"]),
      (&json!("Song - Art"), &json!("Art"))
    );
    assert_eq!(a["status_display_type"], 2);
    let long = activity_of(json!({ "statusDisplay": "track-artist", "title": "x".repeat(200) }));
    assert_eq!(long["details"].as_str().unwrap().chars().count(), 128);
  }

  #[test]
  fn the_lyrics_status_shows_the_line_instead_of_the_artist() {
    let a = activity_of(json!({ "statusDisplay": "lyrics", "line": "line one" }));
    assert_eq!(
      (&a["details"], &a["state"]),
      (&json!("Song"), &json!("line one"))
    );
    assert_eq!(a["status_display_type"], 1);
    for none in [
      json!({ "statusDisplay": "lyrics" }),
      json!({ "statusDisplay": "lyrics", "line": "" }),
    ] {
      let a = activity_of(none);
      assert_eq!(a["state"], "Art");
      assert_eq!(a["status_display_type"], 1);
    }
    let long = activity_of(json!({ "statusDisplay": "lyrics", "line": "x".repeat(300) }));
    assert_eq!(long["state"].as_str().unwrap().chars().count(), 128);
    let short = activity_of(json!({ "statusDisplay": "lyrics", "line": "a" }));
    assert_eq!(short["state"], "a ");
    let paused = activity_of(json!({
      "statusDisplay": "lyrics", "line": "line one", "paused": true, "pausedLabel": "On hold"
    }));
    assert_eq!(paused["state"], "Art · On hold");
    let other = activity_of(json!({ "statusDisplay": "artist", "line": "line one" }));
    assert_eq!(other["state"], "Art");
  }

  #[test]
  fn the_progress_time_sends_start_and_end() {
    let a = activity_of(json!({ "startTimestamp": 50, "duration": 100 }));
    assert_eq!(a["timestamps"], json!({ "start": 50, "end": 150 }));
    let live = activity_of(json!({ "startTimestamp": 50 }));
    assert_eq!(live["timestamps"], json!({ "start": 50 }), "no duration");
  }

  #[test]
  fn a_paused_track_has_no_timestamps_and_a_suffixed_state() {
    let a = activity_of(json!({
      "statusDisplay": "riff", "paused": true, "pausedLabel": "On hold",
      "startTimestamp": 50, "duration": 100
    }));
    assert!(a.get("timestamps").is_none());
    assert_eq!(a["state"], "by Art · On hold");
    let a = activity_of(json!({ "paused": true }));
    assert_eq!(a["state"], "Art · Paused", "fallback label");
  }

  #[test]
  fn the_album_goes_on_the_cover_hover_only_with_a_cover() {
    let a = activity_of(json!({ "thumbnail": "https://i/x.jpg", "album": "Alb" }));
    assert_eq!(
      a["assets"],
      json!({ "large_image": "https://i/x.jpg", "large_text": "Alb" })
    );
    let a = activity_of(json!({ "thumbnail": "https://i/x.jpg", "album": " " }));
    assert_eq!(a["assets"], json!({ "large_image": "https://i/x.jpg" }));
    let a = activity_of(json!({ "thumbnail": "", "album": "Alb" }));
    assert!(a.get("assets").is_none(), "cover cut: no asset");
  }

  fn queue(messages: Vec<Msg>) -> mpsc::UnboundedReceiver<Msg> {
    let (tx, rx) = mpsc::unbounded_channel();
    for message in messages {
      tx.send(message).unwrap();
    }
    rx
  }

  #[test]
  fn queued_updates_and_clears_collapse_to_the_last_one_in_order() {
    let mut rx = queue(vec![
      Msg::Update(json!(2)),
      Msg::Clear,
      Msg::Update(json!(3)),
      Msg::SetEnabled(false),
      Msg::Clear,
      Msg::Update(json!(4)),
      Msg::Reconnect,
      Msg::Reconnect,
    ]);
    assert_eq!(
      coalesce(Msg::Update(json!(1)), &mut rx),
      [
        Msg::Update(json!(3)),
        Msg::SetEnabled(false),
        Msg::Update(json!(4)),
        Msg::Reconnect,
        Msg::Reconnect,
      ]
    );
    assert!(rx.try_recv().is_err());
    let mut empty = queue(Vec::new());
    assert_eq!(coalesce(Msg::Clear, &mut empty), [Msg::Clear]);
  }

  #[tokio::test(start_paused = true)]
  async fn a_presence_off_at_startup_contacts_discord_only_once_enabled() {
    let dials = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&dials);
    let dial: Dial = Box::new(move || {
      counted.fetch_add(1, Ordering::SeqCst);
      async { None }.boxed()
    });
    let handle = start(false, dial, |task| {
      tokio::spawn(task);
    });
    // Longer than a reconnection delay: the clock is paused, nothing is really waited.
    tokio::time::sleep(RECONNECT_DELAY * 4).await;
    assert_eq!(dials.load(Ordering::SeqCst), 0);
    handle.set_enabled(true);
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(dials.load(Ordering::SeqCst), 1);
  }

  /// Needs an open Discord; briefly changes the user presence.
  #[tokio::test]
  #[ignore]
  async fn live_presence() {
    let (mut c, user) = handshake(CLIENT_ID).await.expect("handshake");
    println!("READY user={user}");
    let info = json!({
      "title": "riff-rs test", "artist": "test", "statusDisplay": "artist", "duration": 200,
      "startTimestamp": SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() - 30,
      "url": "https://example.com/x", "thumbnail": ""
    });
    println!("accepted={}", push_track(&mut c, &info).await);
    println!("clear={:?}", set_activity(&mut c, Value::Null).await);
  }

  /// Needs an open Discord; tests the task (connection, disabling, re-enabling, reconnection).
  #[tokio::test]
  #[ignore]
  async fn live_worker() {
    // Discord ignores handshakes for ~30 s after several connections in quick succession.
    async fn wait_for(expected: bool) -> bool {
      for _ in 0..120 {
        if get_connected() == expected {
          return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
      }
      false
    }
    init(true, |task| {
      tokio::spawn(task);
    });
    assert!(wait_for(true).await, "connected at startup");
    update(json!({ "title": "riff-rs test", "artist": "test", "duration": 200 }));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    set_enabled(false);
    assert!(
      wait_for(false).await && !get_enabled(),
      "disconnected once disabled"
    );
    set_enabled(true);
    assert!(
      wait_for(true).await && get_enabled(),
      "reconnected once re-enabled"
    );
    reconnect();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(wait_for(true).await, "reconnected after reconnect()");
    clear();
    tokio::time::sleep(Duration::from_millis(1500)).await;
  }
}
