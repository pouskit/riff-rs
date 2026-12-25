//! User's local channel: single-instance lock, "show yourself", invite links and lyrics stream.
//! Named pipe on Windows (limited to the user, remote clients rejected), Unix socket elsewhere. Never TCP.

use super::protocol::{
  Control, LyricsState, NOT_A_LINK, ProtocolError, READ_TIMEOUT, Reply, Request, Status,
  encode_line, read_request,
};
use super::{Invite, platform};
use interprocess::local_socket::tokio::{Stream, prelude::*};
use interprocess::local_socket::{ListenerOptions, Name};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinHandle;

/// Environment variable that replaces the channel name (tests: never the channel of a real instance).
pub const NAME_OVERRIDE_ENV: &str = "RIFF_IPC_NAME";
/// Clients served at the same time. Later ones are disconnected.
const MAX_CLIENTS: usize = 16;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const FREE_POLL: Duration = Duration::from_millis(50);

/// Channel name: `RIFF_IPC_NAME` if set, otherwise `riff-rs-<user identifier>`.
#[must_use]
pub fn channel_name() -> String {
  let overridden = std::env::var(NAME_OVERRIDE_ENV).ok();
  name_for(&platform::user_id(), overridden.as_deref())
}

/// Name built from the user and an optional override. Only `[A-Za-z0-9_-]` are kept.
#[must_use]
pub fn name_for(user: &str, overridden: Option<&str>) -> String {
  let clean = |text: &str| -> String {
    text
      .chars()
      .map(|c| {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
          c
        } else {
          '_'
        }
      })
      .take(96)
      .collect()
  };
  match overridden.map(str::trim).filter(|name| !name.is_empty()) {
    Some(name) => clean(name),
    None => format!("riff-rs-{}", clean(user)),
  }
}

fn local_name(label: &str) -> io::Result<Name<'static>> {
  #[cfg(windows)]
  {
    use interprocess::local_socket::GenericNamespaced;
    label.to_owned().to_ns_name::<GenericNamespaced>()
  }
  #[cfg(unix)]
  {
    use interprocess::local_socket::GenericFilePath;
    platform::unix::socket_path(label)?.to_fs_name::<GenericFilePath>()
  }
}

/// Client end of the channel. On Windows, the tokio client: it opens the pipe at the identification level, so
/// the process that serves it can never act as this user.
#[cfg(windows)]
type ClientStream = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(not(windows))]
type ClientStream = Stream;

/// Half of a shared stream: `&Stream` reads and writes, which replaces the deprecated `split`.
pub struct Half(Arc<Stream>);

fn halves(stream: Stream) -> (Half, Half) {
  let shared = Arc::new(stream);
  (Half(Arc::clone(&shared)), Half(shared))
}

impl tokio::io::AsyncRead for Half {
  fn poll_read(
    self: std::pin::Pin<&mut Self>,
    cx: &mut std::task::Context<'_>,
    buf: &mut tokio::io::ReadBuf<'_>,
  ) -> std::task::Poll<io::Result<()>> {
    std::pin::Pin::new(&mut &*self.0).poll_read(cx, buf)
  }
}

impl tokio::io::AsyncWrite for Half {
  fn poll_write(
    self: std::pin::Pin<&mut Self>,
    cx: &mut std::task::Context<'_>,
    buf: &[u8],
  ) -> std::task::Poll<io::Result<usize>> {
    std::pin::Pin::new(&mut &*self.0).poll_write(cx, buf)
  }

  fn poll_flush(
    self: std::pin::Pin<&mut Self>,
    cx: &mut std::task::Context<'_>,
  ) -> std::task::Poll<io::Result<()>> {
    std::pin::Pin::new(&mut &*self.0).poll_flush(cx)
  }

  fn poll_shutdown(
    self: std::pin::Pin<&mut Self>,
    cx: &mut std::task::Context<'_>,
  ) -> std::task::Poll<io::Result<()>> {
    std::pin::Pin::new(&mut &*self.0).poll_shutdown(cx)
  }
}

/// What a second instance asks the first one to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opening {
  /// Audio files, or nothing: the window only shows.
  Files(Vec<PathBuf>),
  /// Invite link.
  Invite(Invite),
  /// Terminal command: nothing to show.
  Control(Control),
}

/// Result of the attempt to take the channel.
pub enum Claim {
  /// This instance is the first: it serves the channel.
  Primary(Server),
  /// An instance already answers on the channel.
  Existing,
}

/// Takes the channel: connects first, creates afterwards. On Windows, a creation that fails because of
/// an already taken first pipe looks like an access denial, hence this sequence and the second connection.
pub async fn claim(label: &str, openings: mpsc::UnboundedSender<Opening>) -> io::Result<Claim> {
  claim_with(label, openings, READ_TIMEOUT).await
}

async fn claim_with(
  label: &str,
  openings: mpsc::UnboundedSender<Opening>,
  deadline: Duration,
) -> io::Result<Claim> {
  if connect(label).await.is_ok() {
    return Ok(Claim::Existing);
  }
  match create_listener(label) {
    Ok(listener) => Ok(Claim::Primary(Server::start(listener, openings, deadline))),
    Err(created) => {
      if connect(label).await.is_ok() {
        Ok(Claim::Existing)
      } else {
        Err(created)
      }
    }
  }
}

/// Waits until nothing answers on the channel any more, `limit` at most.
pub async fn wait_until_free(label: &str, limit: Duration) {
  let freed = async {
    while connect(label).await.is_ok() {
      tokio::time::sleep(FREE_POLL).await;
    }
  };
  let _ = tokio::time::timeout(limit, freed).await;
}

/// Connects to the channel of this user. Pipe names are first come, first served: another account can hold the
/// name before Riff, so a pipe it owns is refused before anything is sent.
#[cfg(windows)]
async fn connect(label: &str) -> io::Result<ClientStream> {
  connect_to_owner(label, &platform::windows::user_id()?).await
}

#[cfg(windows)]
async fn connect_to_owner(label: &str, owner: &str) -> io::Result<ClientStream> {
  use tokio::net::windows::named_pipe::ClientOptions;
  use windows::Win32::Foundation::ERROR_PIPE_BUSY;
  const BUSY_RETRY: Duration = Duration::from_millis(20);

  let path = format!(r"\\.\pipe\{label}");
  let open = async {
    loop {
      match ClientOptions::new().open(&path) {
        Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
          tokio::time::sleep(BUSY_RETRY).await;
        }
        opened => return opened,
      }
    }
  };
  let stream = tokio::time::timeout(CONNECT_TIMEOUT, open)
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "channel connection timed out"))??;
  if !platform::windows::is_trusted_owner(&platform::windows::pipe_owner(&stream)?, owner) {
    return Err(io::Error::new(
      io::ErrorKind::PermissionDenied,
      "the local channel belongs to another account",
    ));
  }
  Ok(stream)
}

#[cfg(not(windows))]
async fn connect(label: &str) -> io::Result<ClientStream> {
  let name = local_name(label)?;
  tokio::time::timeout(CONNECT_TIMEOUT, Stream::connect(name))
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "channel connection timed out"))?
}

fn create_listener(label: &str) -> io::Result<interprocess::local_socket::tokio::Listener> {
  let options = ListenerOptions::new().name(local_name(label)?);
  #[cfg(windows)]
  let options = {
    use interprocess::os::windows::local_socket::ListenerOptionsExt;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    let sddl = platform::windows::owner_only_sddl(&platform::windows::user_id()?);
    let wide = widestring::U16CString::from_str(sddl).map_err(io::Error::other)?;
    options.security_descriptor(SecurityDescriptor::deserialize(&wide)?)
  };
  #[cfg(unix)]
  let options = options.try_overwrite(true);
  options.create_tokio()
}

/// Channel server: its tasks stop when it is dropped.
pub struct Server {
  lyrics: watch::Sender<LyricsState>,
  status: watch::Sender<Status>,
  task: JoinHandle<()>,
}

struct Shared {
  openings: mpsc::UnboundedSender<Opening>,
  lyrics: watch::Receiver<LyricsState>,
  status: watch::Receiver<Status>,
  deadline: Duration,
}

impl Server {
  fn start(
    listener: interprocess::local_socket::tokio::Listener,
    openings: mpsc::UnboundedSender<Opening>,
    deadline: Duration,
  ) -> Self {
    let (lyrics, receiver) = watch::channel(LyricsState::default());
    let (status, told) = watch::channel(Status::default());
    let shared = Arc::new(Shared {
      openings,
      lyrics: receiver,
      status: told,
      deadline,
    });
    Self {
      lyrics,
      status,
      task: tokio::spawn(accept_loop(listener, shared)),
    }
  }

  /// State given to `riff status`.
  pub fn publish_status(&self, status: Status) {
    self.status.send_if_modified(|current| {
      let changed = *current != status;
      if changed {
        *current = status;
      }
      changed
    });
  }

  /// Publishes the lyrics state; connected clients receive it if it changed.
  pub fn publish(&self, state: LyricsState) {
    self.lyrics.send_if_modified(|current| {
      let changed = *current != state;
      if changed {
        *current = state;
      }
      changed
    });
  }
}

impl Drop for Server {
  fn drop(&mut self) {
    self.task.abort();
  }
}

async fn accept_loop(listener: interprocess::local_socket::tokio::Listener, shared: Arc<Shared>) {
  let slots = Arc::new(Semaphore::new(MAX_CLIENTS));
  loop {
    let stream = match listener.accept().await {
      Ok(stream) => stream,
      Err(error) => {
        tracing::warn!(%error, "connection rejected by the local channel");
        tokio::time::sleep(Duration::from_millis(100)).await;
        continue;
      }
    };
    let Ok(slot) = Arc::clone(&slots).try_acquire_owned() else {
      tracing::warn!("too many clients on the local channel, connection closed");
      continue;
    };
    let shared = Arc::clone(&shared);
    tokio::spawn(async move {
      handle(stream, &shared).await;
      drop(slot);
    });
  }
}

async fn handle(stream: Stream, shared: &Shared) {
  let (mut reader, mut writer) = halves(stream);
  let opening = match read_request(&mut reader, shared.deadline).await {
    Ok(Request::Control { action }) => Ok(Opening::Control(action)),
    Ok(Request::Status) => {
      let status = shared.status.borrow().clone();
      write_line(&mut writer, &status).await;
      return;
    }
    Ok(Request::Lyrics) => {
      return stream_lyrics(&mut reader, &mut writer, shared.lyrics.clone()).await;
    }
    Ok(Request::Show { paths }) => Ok(Opening::Files(
      paths.into_iter().map(PathBuf::from).collect(),
    )),
    Ok(Request::Open { link }) => Invite::from_link(&link)
      .map(Opening::Invite)
      .ok_or_else(|| ProtocolError::Invalid(NOT_A_LINK.into())),
    Err(error) => Err(error),
  };
  let reply = match opening {
    Ok(opening) => match shared.openings.send(opening) {
      Ok(()) => Reply::ok(),
      Err(_) => Reply {
        ok: false,
        error: Some("application closing".into()),
      },
    },
    Err(error) => {
      tracing::debug!(%error, "local channel request rejected");
      Reply::refused(&error)
    }
  };
  write_line(&mut writer, &reply).await;
}

async fn write_line<W, T>(writer: &mut W, value: &T) -> bool
where
  W: tokio::io::AsyncWrite + Unpin,
  T: serde::Serialize,
{
  let line = encode_line(value);
  let write = async {
    writer.write_all(&line).await?;
    writer.flush().await
  };
  matches!(tokio::time::timeout(WRITE_TIMEOUT, write).await, Ok(Ok(())))
}

/// Sends the current state, then each change, until the client disconnects or the server ends.
async fn stream_lyrics<R, W>(
  reader: &mut R,
  writer: &mut W,
  mut updates: watch::Receiver<LyricsState>,
) where
  R: tokio::io::AsyncRead + Unpin,
  W: tokio::io::AsyncWrite + Unpin,
{
  let first = updates.borrow_and_update().clone();
  if !write_line(writer, &first).await {
    return;
  }
  let mut probe = [0u8; 64];
  loop {
    tokio::select! {
      changed = updates.changed() => {
        if changed.is_err() {
          return;
        }
        let state = updates.borrow_and_update().clone();
        if !write_line(writer, &state).await {
          return;
        }
      }
      // The client sends nothing after its request: any read that returns means it has left.
      read = reader.read(&mut probe) => {
        if !matches!(read, Ok(n) if n > 0) {
          return;
        }
      }
    }
  }
}

/// Error of a channel client.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
  #[error("no running Riff on the local channel: {0}")]
  Unreachable(io::Error),
  #[error("refused by Riff: {0}")]
  Refused(String),
  #[error("protocol error: {0}")]
  Protocol(#[from] ProtocolError),
  #[error("io error: {0}")]
  Io(io::Error),
}

/// Second instance: asks the first one to show itself and open the given files.
pub async fn notify_show(label: &str, paths: Vec<String>) -> Result<(), ClientError> {
  send(label, &Request::Show { paths }).await
}

/// Second instance: hands an invite link to the first one.
pub async fn notify_open(label: &str, link: String) -> Result<(), ClientError> {
  send(label, &Request::Open { link }).await
}

/// Sends a request and reads its reply.
async fn send(label: &str, request: &Request) -> Result<(), ClientError> {
  let line = exchange(label, request).await?;
  let reply: Reply =
    serde_json::from_str(&line).map_err(|error| ProtocolError::Invalid(error.to_string()))?;
  if reply.ok {
    Ok(())
  } else {
    Err(ClientError::Refused(reply.error.unwrap_or_default()))
  }
}

/// Sends a request and reads the one line that answers it.
async fn exchange(label: &str, request: &Request) -> Result<String, ClientError> {
  let stream = connect(label).await.map_err(ClientError::Unreachable)?;
  let (reader, mut writer) = tokio::io::split(stream);
  if !write_line(&mut writer, request).await {
    return Err(ClientError::Io(io::Error::other("write failed")));
  }
  let mut lines = BufReader::new(reader.take(super::protocol::MAX_LINE as u64 + 1));
  let mut reply = String::new();
  tokio::time::timeout(READ_TIMEOUT, lines.read_line(&mut reply))
    .await
    .map_err(|_| ClientError::Protocol(ProtocolError::Timeout))?
    .map_err(ClientError::Io)?;
  Ok(reply.trim_end().to_string())
}

/// `riff play` and the like.
pub async fn send_control(label: &str, action: Control) -> Result<(), ClientError> {
  send(label, &Request::Control { action }).await
}

/// `riff status`.
pub async fn fetch_status(label: &str) -> Result<Status, ClientError> {
  let line = exchange(label, &Request::Status).await?;
  serde_json::from_str(&line).map_err(|error| {
    // A Riff without this request refuses it.
    match serde_json::from_str::<Reply>(&line) {
      Ok(reply) => ClientError::Refused(reply.error.unwrap_or_default()),
      Err(_) => ProtocolError::Invalid(error.to_string()).into(),
    }
  })
}

/// Subscriber to the lyrics stream (`riff lyrics`).
pub struct LyricsClient {
  lines: BufReader<ReadHalf<ClientStream>>,
  _writer: WriteHalf<ClientStream>,
}

impl LyricsClient {
  /// Connects and subscribes. The first state arrives right away.
  pub async fn connect(label: &str) -> Result<Self, ClientError> {
    let stream = connect(label).await.map_err(ClientError::Unreachable)?;
    let (reader, mut writer) = tokio::io::split(stream);
    if !write_line(&mut writer, &Request::Lyrics).await {
      return Err(ClientError::Io(io::Error::other("write failed")));
    }
    Ok(Self {
      lines: BufReader::new(reader),
      _writer: writer,
    })
  }

  /// Next state, `None` when the server closes the channel.
  pub async fn next(&mut self) -> Result<Option<LyricsState>, ClientError> {
    let mut line = Vec::new();
    let mut limited = (&mut self.lines).take(super::protocol::MAX_LINE as u64 + 1);
    let read = limited
      .read_until(b'\n', &mut line)
      .await
      .map_err(ClientError::Io)?;
    if read == 0 {
      return Ok(None);
    }
    if line.last() != Some(&b'\n') {
      return Err(
        if line.len() > super::protocol::MAX_LINE {
          ProtocolError::TooLarge
        } else {
          ProtocolError::Closed
        }
        .into(),
      );
    }
    serde_json::from_slice(&line)
      .map(Some)
      .map_err(|error| ProtocolError::Invalid(error.to_string()).into())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::jam::code::JamCode;
  use crate::jam::link;
  use riff_core::services::shared_list::SharedList;
  use std::sync::atomic::{AtomicU32, Ordering};

  const SHORT: Duration = Duration::from_millis(150);

  fn unique() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
      "riff-test-{}-{}",
      std::process::id(),
      NEXT.fetch_add(1, Ordering::Relaxed)
    )
  }

  async fn primary(label: &str, deadline: Duration) -> (Server, mpsc::UnboundedReceiver<Opening>) {
    let (tx, rx) = mpsc::unbounded_channel();
    match claim_with(label, tx, deadline).await.expect("claim") {
      Claim::Primary(server) => (server, rx),
      Claim::Existing => panic!("the name {label} was already taken"),
    }
  }

  #[test]
  fn name_keeps_the_user_and_cleans_odd_characters() {
    assert_eq!(name_for("S-1-5-21-1", None), "riff-rs-S-1-5-21-1");
    assert_eq!(name_for("a b\\c/é", None), "riff-rs-a_b_c__");
  }

  #[test]
  fn name_override_replaces_the_default_and_ignores_blanks() {
    assert_eq!(name_for("u", Some(" test.1 ")), "test_1");
    assert_eq!(name_for("u", Some("  ")), "riff-rs-u");
  }

  #[tokio::test]
  async fn first_claim_is_primary_and_second_sees_it() {
    let label = unique();
    let (_server, _rx) = primary(&label, SHORT).await;
    let (tx, _rx2) = mpsc::unbounded_channel();
    assert!(matches!(
      claim_with(&label, tx, SHORT).await,
      Ok(Claim::Existing)
    ));
  }

  #[tokio::test]
  async fn the_channel_is_free_again_after_the_server_is_dropped() {
    let label = unique();
    let (server, _rx) = primary(&label, SHORT).await;
    drop(server);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (tx, _rx2) = mpsc::unbounded_channel();
    assert!(matches!(
      claim_with(&label, tx, SHORT).await,
      Ok(Claim::Primary(_))
    ));
  }

  #[tokio::test]
  async fn a_free_channel_is_not_waited_for() {
    let started = std::time::Instant::now();
    wait_until_free(&unique(), Duration::from_secs(5)).await;
    assert!(started.elapsed() < Duration::from_secs(1));
  }

  #[tokio::test]
  async fn the_wait_ends_when_the_holder_leaves() {
    const HELD: Duration = Duration::from_millis(300);
    let label = unique();
    let (server, _rx) = primary(&label, SHORT).await;
    let started = std::time::Instant::now();
    let release = tokio::spawn(async move {
      tokio::time::sleep(HELD).await;
      drop(server);
    });
    wait_until_free(&label, Duration::from_secs(5)).await;
    assert!(started.elapsed() >= HELD);
    assert!(started.elapsed() < Duration::from_secs(3));
    release.await.expect("released");
    let _primary = primary(&label, SHORT).await;
  }

  #[tokio::test]
  async fn the_wait_for_a_held_channel_is_bounded() {
    const LIMIT: Duration = Duration::from_millis(300);
    let label = unique();
    let (_server, _rx) = primary(&label, SHORT).await;
    let started = std::time::Instant::now();
    wait_until_free(&label, LIMIT).await;
    assert!(started.elapsed() >= LIMIT);
    assert!(started.elapsed() < Duration::from_secs(3));
  }

  #[tokio::test]
  async fn a_playlist_link_reaches_the_primary_from_a_second_launch() {
    let label = unique();
    let (_server, mut rx) = primary(&label, READ_TIMEOUT).await;
    let ids = (0..150).map(|n| format!("video-{n:05}")).collect();
    let list = SharedList::new(&"é".repeat(60), ids).expect("list");
    let invite = Invite::Playlist(list);
    notify_open(&label, invite.app_link())
      .await
      .expect("accepted");
    assert_eq!(rx.recv().await, Some(Opening::Invite(invite)));
  }

  fn jam_code() -> JamCode {
    JamCode::parse("K7Q-M2X").expect("code")
  }

  #[tokio::test]
  async fn a_jam_link_reaches_the_primary_as_its_code() {
    let label = unique();
    let (_server, mut rx) = primary(&label, READ_TIMEOUT).await;
    notify_open(&label, link::app_link(&jam_code()))
      .await
      .expect("accepted");
    assert_eq!(
      rx.recv().await,
      Some(Opening::Invite(Invite::Jam(jam_code())))
    );
  }

  #[tokio::test]
  async fn an_open_request_without_a_jam_link_is_refused_and_nothing_is_opened() {
    let label = unique();
    let (_server, mut rx) = primary(&label, READ_TIMEOUT).await;
    let long = format!("riff://jam/{}", "A".repeat(10_000));
    for bad in ["riff://jam/K7Q-M2", "C:/a.mp3", &long] {
      let refused = notify_open(&label, bad.to_string()).await;
      assert!(
        matches!(refused, Err(ClientError::Refused(_))),
        "{refused:?}"
      );
    }
    notify_show(&label, vec![]).await.expect("still serving");
    assert_eq!(rx.recv().await, Some(Opening::Files(Vec::new())));
  }

  fn status() -> Status {
    Status {
      playing: true,
      title: "Title".into(),
      artist: "Artist".into(),
      album: String::new(),
      position: 12.3,
      duration: 200.0,
      volume: 80,
    }
  }

  #[tokio::test]
  async fn a_control_reaches_the_primary_and_the_status_comes_back() {
    let label = unique();
    let (server, mut rx) = primary(&label, READ_TIMEOUT).await;
    send_control(&label, Control::VolumeBy(-5))
      .await
      .expect("accepted");
    assert_eq!(
      rx.recv().await,
      Some(Opening::Control(Control::VolumeBy(-5)))
    );
    assert_eq!(
      fetch_status(&label).await.expect("status"),
      Status::default()
    );
    server.publish_status(status());
    assert_eq!(fetch_status(&label).await.expect("status"), status());
    let refused = send_control(&label, Control::Volume(101)).await;
    assert!(
      matches!(refused, Err(ClientError::Refused(_))),
      "{refused:?}"
    );
    assert!(rx.try_recv().is_err());
  }

  #[tokio::test]
  async fn a_client_that_does_not_read_its_status_holds_nobody() {
    let label = unique();
    let (server, _rx) = primary(&label, READ_TIMEOUT).await;
    server.publish_status(Status {
      title: "x".repeat(super::super::protocol::MAX_STATUS_CHARS),
      ..status()
    });
    let mut deaf = Vec::new();
    for _ in 0..4 {
      let mut stream = connect(&label).await.expect("connect");
      stream
        .write_all(&encode_line(&Request::Status))
        .await
        .expect("write");
      deaf.push(stream);
    }
    fetch_status(&label).await.expect("still serving");
  }

  #[tokio::test]
  async fn show_reaches_the_primary_with_the_paths() {
    let label = unique();
    let (_server, mut rx) = primary(&label, SHORT).await;
    notify_show(&label, vec!["a.mp3".into(), "b.flac".into()])
      .await
      .expect("show");
    assert_eq!(
      rx.recv().await,
      Some(Opening::Files(vec!["a.mp3".into(), "b.flac".into()]))
    );
  }

  async fn raw_exchange(label: &str, bytes: &[u8]) -> Option<Reply> {
    let stream = connect(label).await.expect("connect");
    let (reader, mut writer) = tokio::io::split(stream);
    let _ = writer.write_all(bytes).await;
    let _ = writer.flush().await;
    let mut lines = BufReader::new(reader);
    let mut reply = String::new();
    let read = tokio::time::timeout(Duration::from_secs(3), lines.read_line(&mut reply))
      .await
      .ok()?
      .ok()?;
    if read == 0 {
      None
    } else {
      serde_json::from_str(reply.trim_end()).ok()
    }
  }

  #[tokio::test]
  async fn a_too_large_message_is_refused_and_the_server_keeps_working() {
    let label = unique();
    let (_server, mut rx) = primary(&label, SHORT).await;
    let mut bytes = vec![b'a'; 70 * 1024];
    bytes.push(b'\n');
    let reply = raw_exchange(&label, &bytes).await.expect("reply");
    assert!(!reply.ok);
    assert!(rx.try_recv().is_err());
    notify_show(&label, vec![]).await.expect("still serving");
  }

  #[tokio::test]
  async fn a_line_that_is_not_json_is_refused_and_the_server_keeps_working() {
    let label = unique();
    let (_server, mut rx) = primary(&label, SHORT).await;
    let reply = raw_exchange(&label, b"not json\n").await.expect("reply");
    assert!(!reply.ok);
    assert!(rx.try_recv().is_err());
    notify_show(&label, vec![]).await.expect("still serving");
  }

  #[tokio::test]
  async fn a_silent_client_is_disconnected_after_the_deadline() {
    let label = unique();
    let (_server, _rx) = primary(&label, SHORT).await;
    let stream = connect(&label).await.expect("connect");
    let (reader, _writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader);
    let mut reply = String::new();
    let started = std::time::Instant::now();
    let read = tokio::time::timeout(Duration::from_secs(3), lines.read_line(&mut reply))
      .await
      .expect("server must answer")
      .expect("read");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(read == 0 || reply.contains("\"ok\":false"), "{reply:?}");
  }

  #[tokio::test]
  async fn lyrics_client_gets_the_current_state_then_updates_then_the_end() {
    let label = unique();
    let (server, _rx) = primary(&label, SHORT).await;
    server.publish(LyricsState {
      title: "T".into(),
      artist: "A".into(),
      line: "one".into(),
      playing: true,
    });
    let mut client = LyricsClient::connect(&label).await.expect("connect");
    let first = client.next().await.expect("read").expect("state");
    assert_eq!(first.line, "one");
    server.publish(LyricsState {
      line: "two".into(),
      ..first
    });
    assert_eq!(
      client.next().await.expect("read").expect("state").line,
      "two"
    );
    drop(server);
    assert!(client.next().await.expect("clean end").is_none());
  }

  #[tokio::test]
  async fn notify_without_a_server_reports_unreachable() {
    let error = notify_show(&unique(), vec![])
      .await
      .expect_err("nobody listens");
    assert!(matches!(error, ClientError::Unreachable(_)), "{error}");
  }

  #[cfg(windows)]
  #[tokio::test]
  async fn a_pipe_owned_by_another_account_is_refused() {
    let label = unique();
    let (_server, _rx) = primary(&label, SHORT).await;
    let refused = connect_to_owner(&label, "S-1-5-18")
      .await
      .expect_err("owned by the test user");
    assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    connect(&label).await.expect("own pipe");
  }

  /// A server can only identify the client, not act in its name.
  #[cfg(windows)]
  #[tokio::test]
  async fn the_server_cannot_impersonate_the_client() {
    use interprocess::os::windows::named_pipe::{PipeListenerOptions, pipe_mode};
    use std::io::Read;

    let label = unique();
    let listener = PipeListenerOptions::new()
      .path(format!(r"\\.\pipe\{label}"))
      .create_duplex::<pipe_mode::Bytes>()
      .expect("pipe");
    let server = std::thread::spawn(move || {
      let mut stream = listener.accept().expect("accept");
      // Windows refuses to impersonate before the first read.
      stream.read_exact(&mut [0]).expect("read");
      let _as_client = stream.impersonate_client().expect("impersonate");
      platform::windows::thread_impersonation_level().expect("level")
    });
    let mut client = connect(&label).await.expect("connect");
    client.write_all(b"x").await.expect("write");
    let level = server.join().expect("server");
    assert_eq!(level, windows::Win32::Security::SecurityIdentification);
  }

  #[cfg(windows)]
  #[tokio::test]
  async fn the_pipe_grants_access_to_the_current_user_only() {
    let label = unique();
    let (_server, _rx) = primary(&label, SHORT).await;
    let dacl = platform::windows::dacl_of_pipe(&label).expect("security descriptor");
    // Binary comparison: the SDDL conversion rewrites some SIDs as aliases (`LA`, ...).
    // GENERIC_ALL is translated by the kernel to FILE_ALL_ACCESS.
    assert!(dacl.protected, "{dacl:?}");
    assert_eq!(dacl.ace_count, 1, "{dacl:?}");
    assert_eq!(dacl.ace_type, 0, "{dacl:?}");
    assert_eq!(dacl.ace_flags, 0, "{dacl:?}");
    assert_eq!(
      dacl.mask,
      windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS.0,
      "{dacl:?}"
    );
    assert!(dacl.sid_is_current_user, "{dacl:?}");
  }
}
