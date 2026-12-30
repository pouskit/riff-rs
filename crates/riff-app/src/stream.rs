//! Audio source of a track: file, or stream read through the core without an HTTP server.

use crate::backend::{Backend, BackendError, local_url};
use crate::hls::{self, HlsError};
use crate::offline::MIN_AUDIO_BYTES;
use crate::user_data::{Track, is_youtube_id};
use bytes::{Buf, Bytes};
use iced::futures::StreamExt;
use iced::futures::future::BoxFuture;
use iced::futures::stream::BoxStream;
use riff_audio::{RangeFetcher, Source};
use riff_core::core::Core;
use riff_core::dispatch;
use riff_core::error::CoreError;
use riff_core::logging::redact_urls;
use riff_core::reply::{HeaderLite, Method, Params, Reply};
use riff_core::services::matching::best_match;
use riff_core::util::{clean_track_id, strip_youtube_topic};
use serde_json::Value;
use std::any::Any;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use url::Url;

const PROXY_PATH: &str = "/api/audio-proxy";
/// Stream resolution timeout (`playTrack`).
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(22);
/// Share of [`RESOLVE_TIMEOUT`] given to the chosen video.
const CHOSEN_TIMEOUT: Duration = Duration::from_secs(8);
/// Wait for a track that can be skipped for a saved one.
const SHORT_TIMEOUT: Duration = Duration::from_secs(8);

fn header_of<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
  headers
    .iter()
    .find(|(key, _)| key.eq_ignore_ascii_case(name))
    .map(|(_, value)| value.as_str())
}

/// Total size announced by a response: `Content-Range`, otherwise `Content-Length` of a full response.
fn total_len(status: u16, headers: &[(String, String)]) -> Option<u64> {
  let from_range = header_of(headers, "content-range")
    .and_then(|range| range.rsplit('/').next())
    .and_then(|total| total.trim().parse().ok());
  from_range
    .or_else(|| {
      (status == 200)
        .then(|| header_of(headers, "content-length"))
        .flatten()
        .and_then(|length| length.trim().parse().ok())
    })
    .filter(|len| *len > 0)
}

/// Pauses before each reconnection of a body cut by the network. The first is immediate: the
/// server closed a connection read at playback pace and a new one answers at once (measured), while
/// the audio ring only holds 0.25 s.
///
/// The later pauses keep the tolerance to a real network drop (refused connection, DNS) near 2.5 s.
const RECONNECT_BACKOFF: [Duration; 3] = [
  Duration::ZERO,
  Duration::from_millis(500),
  Duration::from_secs(2),
];
/// Useful bytes a reopened body must deliver before the attempts are given back. Without it a server
/// that sends one byte then cuts would loop requests with no delay.
const RESUME_PROGRESS_BYTES: u64 = 64 << 10;
/// Time allowed to reopen a cut body.
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Statuses of an expired URL: re-resolving, not reconnecting, fixes them.
const EXPIRED_STATUSES: [u16; 3] = [403, 404, 410];

/// Size of the bounded ranges requested from googlevideo. Each one is read in one go at network speed:
/// that host cuts a connection read at playback pace about 46 s after its opening (measured 2026-12-10),
/// while a 512 KiB burst never was. 512 KiB is 26 to 33 s of the usual 128 to 160 kbit/s audio, far above
/// the reopening delay, and costs at most `2 * CHUNK_BYTES` of buffered bytes per open reader.
const CHUNK_BYTES: u64 = 512 << 10;
/// Copy buffer of the producer thread: the pipe lock is held for one piece at most.
const PIPE_PIECE: usize = 64 << 10;

/// Opens the same resource again from a byte offset.
type Reopen = Box<dyn Fn(u64) -> BoxFuture<'static, Result<Reply, String>> + Send>;

/// How a body cut by the network is reopened.
struct Resume {
  reopen: Reopen,
  backoff: Vec<Duration>,
}

/// Reads a body as a stream from a blocking thread.
struct StreamReader {
  body: BoxStream<'static, Result<Bytes, CoreError>>,
  chunk: Bytes,
  skip: u64,
  runtime: Handle,
  /// Bytes received from the body and size announced by `Content-Length`, for the log.
  received: u64,
  expected: Option<u64>,
  /// Absolute offset of the next byte handed to the caller.
  offset: u64,
  resume: Option<Resume>,
  /// Reconnections since the last real progress (`RESUME_PROGRESS_BYTES` after a reopening).
  attempts: usize,
  /// Useful bytes received since the last reopening.
  since_reopen: u64,
}

impl StreamReader {
  /// Reopens the body at `offset`; false when the error must reach the caller.
  fn reconnect(&mut self) -> bool {
    let Some(resume) = &self.resume else {
      return false;
    };
    match open_with_backoff(resume, self.offset, &mut self.attempts, &self.runtime) {
      Ok((status, headers, body)) => {
        tracing::info!(
          attempt = self.attempts,
          offset = self.offset,
          "stream: reconnected after a read error"
        );
        self.skip = if status == 206 { 0 } else { self.offset };
        self.expected =
          header_of(&headers, "content-length").and_then(|length| length.trim().parse().ok());
        self.received = 0;
        self.since_reopen = 0;
        self.body = body;
        true
      }
      Err(_) => false,
    }
  }
}

/// Body of an opened response with its status and headers.
type Opened = (
  u16,
  Vec<(String, String)>,
  BoxStream<'static, Result<Bytes, CoreError>>,
);

/// Reopens at `offset`, pausing as `resume.backoff` says. `Err(Some(status))` is a terminal status
/// (expired URL or 416), `Err(None)` means the attempts ran out.
fn open_with_backoff(
  resume: &Resume,
  offset: u64,
  attempts: &mut usize,
  runtime: &Handle,
) -> Result<Opened, Option<u16>> {
  while let Some(delay) = resume.backoff.get(*attempts).copied() {
    *attempts += 1;
    if !delay.is_zero() {
      std::thread::sleep(delay);
    }
    let reopening = (resume.reopen)(offset);
    let opened =
      runtime.block_on(async { tokio::time::timeout(RECONNECT_TIMEOUT, reopening).await });
    match opened {
      Ok(Ok(Reply::Stream {
        status,
        headers,
        body,
      }))
        if (200..300).contains(&status) =>
      {
        return Ok((status, headers, body));
      }
      Ok(Ok(reply)) => {
        let upstream = match &reply {
          Reply::Stream { headers, .. } => {
            header_of(headers, "x-upstream-status").and_then(|status| status.trim().parse().ok())
          }
          _ => None,
        };
        let status = upstream.unwrap_or_else(|| reply.status());
        tracing::warn!(status, "stream: reconnection refused");
        if EXPIRED_STATUSES.contains(&status) || status == 416 {
          return Err(Some(status));
        }
      }
      Ok(Err(err)) => {
        tracing::warn!(error = %redact_urls(&err), "stream: reconnection failed");
      }
      Err(_) => tracing::warn!("stream: reconnection timed out"),
    }
  }
  Err(None)
}

impl Read for StreamReader {
  fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
    while self.chunk.is_empty() {
      match self.runtime.block_on(self.body.next()) {
        None => {
          if self
            .expected
            .is_some_and(|expected| self.received < expected)
          {
            tracing::warn!(
              received = self.received,
              expected = self.expected,
              "stream ended before the announced size"
            );
          }
          return Ok(0);
        }
        Some(Err(err)) => {
          tracing::warn!(
            error = %redact_urls(&err.to_string()),
            received = self.received,
            "stream read interrupted"
          );
          if self.reconnect() {
            continue;
          }
          return Err(io::Error::other(err.to_string()));
        }
        Some(Ok(mut chunk)) => {
          self.received += chunk.len() as u64;
          let dropped = self.skip.min(chunk.len() as u64);
          self.skip -= dropped;
          self.chunk = chunk.split_off(dropped as usize);
          // Only bytes past the skipped prefix are progress: a resume answered with 200 from byte 0
          // that keeps dying before the offset must still run out of attempts.
          self.since_reopen += self.chunk.len() as u64;
          if self.since_reopen >= RESUME_PROGRESS_BYTES {
            self.attempts = 0;
          }
        }
      }
    }
    let count = buffer.len().min(self.chunk.len());
    buffer[..count].copy_from_slice(&self.chunk.split_to(count));
    self.offset += count as u64;
    Ok(count)
  }
}

/// Reader of a core response starting at byte `start`.
pub(crate) fn reply_reader(
  reply: Reply,
  start: u64,
  runtime: &Handle,
) -> io::Result<Box<dyn Read + Send>> {
  resumable_reader(reply, start, runtime, None)
}

/// Like `reply_reader`; a stream cut by the network is reopened through `resume`.
fn resumable_reader(
  reply: Reply,
  start: u64,
  runtime: &Handle,
  resume: Option<Resume>,
) -> io::Result<Box<dyn Read + Send>> {
  let status = reply.status();
  if !(200..300).contains(&status) {
    return Err(io::Error::other(format!("HTTP {status}")));
  }
  // A server that ignores the range returns 200 and the file from the start.
  let skip = if status == 206 { 0 } else { start };
  match reply {
    Reply::Stream { body, headers, .. } => Ok(Box::new(StreamReader {
      body,
      chunk: Bytes::new(),
      skip,
      runtime: runtime.clone(),
      received: 0,
      expected: header_of(&headers, "content-length").and_then(|length| length.trim().parse().ok()),
      offset: start,
      resume,
      attempts: 0,
      since_reopen: 0,
    })),
    Reply::Bytes { body, .. } => {
      let mut cursor = Cursor::new(body);
      cursor.set_position(skip);
      Ok(Box::new(cursor))
    }
    Reply::File { path, range, .. } => {
      let mut file = File::open(path)?;
      match range {
        Some((first, last)) => {
          file.seek(SeekFrom::Start(first))?;
          Ok(Box::new(file.take(last - first + 1)))
        }
        None => {
          file.seek(SeekFrom::Start(skip))?;
          Ok(Box::new(file))
        }
      }
    }
    Reply::Json { .. } | Reply::Text { .. } => Err(io::Error::other("response without bytes")),
  }
}

/// Opens the bytes `[start, end)` of the resource.
type OpenRange = Arc<dyn Fn(u64, u64) -> BoxFuture<'static, Result<Reply, String>> + Send + Sync>;

enum PipeState {
  Open,
  Eof,
  Failed(String),
}

struct Pipe {
  pieces: VecDeque<Bytes>,
  unread: u64,
  state: PipeState,
  cancel: bool,
}

/// Bytes handed from the producer thread to the reader, bounded by the producer's back-pressure.
struct Shared {
  pipe: Mutex<Pipe>,
  ready: Condvar,
  /// Chunk size: the producer opens a range only while `unread <= k`.
  k: u64,
}

impl Shared {
  fn lock(&self) -> MutexGuard<'_, Pipe> {
    self.pipe.lock().unwrap_or_else(PoisonError::into_inner)
  }

  /// Ends the stream unless it already ended.
  fn finish(&self, state: PipeState) {
    let mut pipe = self.lock();
    if matches!(pipe.state, PipeState::Open) {
      pipe.state = state;
    }
    drop(pipe);
    self.ready.notify_all();
  }
}

/// Fails the pipe when the producer thread dies without a verdict (panic), so the reader never waits forever.
struct FailOnDrop(Arc<Shared>);

impl Drop for FailOnDrop {
  fn drop(&mut self) {
    self
      .0
      .finish(PipeState::Failed("chunk producer stopped".to_string()));
  }
}

/// Reader fed by a thread that fetches bounded ranges, each read at network speed.
struct ChunkedReader {
  shared: Arc<Shared>,
}

impl ChunkedReader {
  #[cfg(test)]
  fn unread(&self) -> u64 {
    self.shared.lock().unread
  }
}

impl Read for ChunkedReader {
  fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
    if buffer.is_empty() {
      return Ok(0);
    }
    let mut pipe = self.shared.lock();
    loop {
      if let Some(front) = pipe.pieces.front_mut() {
        let count = buffer.len().min(front.len());
        buffer[..count].copy_from_slice(&front.split_to(count));
        if front.is_empty() {
          pipe.pieces.pop_front();
        }
        pipe.unread -= count as u64;
        let wake = pipe.unread <= self.shared.k;
        drop(pipe);
        if wake {
          self.shared.ready.notify_all();
        }
        return Ok(count);
      }
      match &pipe.state {
        PipeState::Open => {
          pipe = self
            .shared
            .ready
            .wait(pipe)
            .unwrap_or_else(PoisonError::into_inner);
        }
        PipeState::Eof => return Ok(0),
        // Never `UnexpectedEof`: the decoder would take it for a clean end of stream.
        PipeState::Failed(message) => return Err(io::Error::other(message.clone())),
      }
    }
  }
}

impl Drop for ChunkedReader {
  fn drop(&mut self) {
    // No join: the decoding thread must not wait for a network read.
    let mut pipe = self.shared.lock();
    pipe.cancel = true;
    pipe.pieces.clear();
    pipe.unread = 0;
    drop(pipe);
    self.shared.ready.notify_all();
  }
}

/// Start offset of a `Content-Range: bytes a-b/total` value.
fn content_range_start(value: &str) -> Option<u64> {
  value
    .trim()
    .strip_prefix("bytes")?
    .trim_start()
    .split('-')
    .next()?
    .trim()
    .parse()
    .ok()
}

fn stream_parts(reply: Reply) -> Option<Opened> {
  match reply {
    Reply::Stream {
      status,
      headers,
      body,
    } => Some((status, headers, body)),
    _ => None,
  }
}

/// Producer loop: reads `[start, total)` in ranges of `shared.k` bytes. `None` when the reader left.
fn produce(
  shared: &Shared,
  mut first: Option<Reply>,
  start: u64,
  total: u64,
  open: &OpenRange,
  runtime: &Handle,
) -> Option<PipeState> {
  let k = shared.k;
  let mut pos = start;
  let mut empties = 0u8;
  let mut warned_full = false;
  let mut piece = vec![0u8; PIPE_PIECE];
  loop {
    if pos >= total {
      return Some(PipeState::Eof);
    }
    {
      let pipe = shared.lock();
      let pipe = shared
        .ready
        .wait_while(pipe, |pipe| pipe.unread > k && !pipe.cancel)
        .unwrap_or_else(PoisonError::into_inner);
      if pipe.cancel {
        return None;
      }
    }
    let chunk_end = (pos + k).min(total);
    let began = Instant::now();
    let began_at = pos;
    let resume = {
      let open = Arc::clone(open);
      Resume {
        reopen: Box::new(move |offset| open(offset, chunk_end)),
        backoff: RECONNECT_BACKOFF.to_vec(),
      }
    };
    let opened = match first.take() {
      Some(reply) => stream_parts(reply).ok_or(None),
      None => open_with_backoff(&resume, pos, &mut 0, runtime),
    };
    let (status, headers, body) = match opened {
      Ok(parts) => parts,
      Err(Some(416)) if pos > start => {
        tracing::warn!(pos, "stream: range past the end, announced size too large");
        return Some(PipeState::Eof);
      }
      Err(Some(status)) => return Some(PipeState::Failed(format!("HTTP {status}"))),
      Err(None) => return Some(PipeState::Failed("stream reopening failed".to_string())),
    };
    if status == 206 {
      let from = header_of(&headers, "content-range").and_then(content_range_start);
      if from.is_some_and(|from| from != pos) {
        return Some(PipeState::Failed("range mismatch".to_string()));
      }
    } else if !warned_full {
      warned_full = true;
      tracing::warn!(
        status,
        "stream: bounded range answered in full, skipping to the offset"
      );
    }
    // A full answer carries the rest of the title: read it once to `total` instead of asking again.
    let end = if status == 206 { chunk_end } else { total };
    let mut reader = StreamReader {
      body,
      chunk: Bytes::new(),
      skip: if status == 206 { 0 } else { pos },
      runtime: runtime.clone(),
      received: 0,
      expected: header_of(&headers, "content-length").and_then(|length| length.trim().parse().ok()),
      offset: pos,
      resume: Some(resume),
      attempts: 0,
      since_reopen: 0,
    };
    let mut remaining = end - pos;
    let mut failure = None;
    // Read to the end of the body even once `remaining` is zero, so the connection ends cleanly.
    loop {
      let room = usize::try_from(remaining).map_or(PIPE_PIECE, |r| r.min(PIPE_PIECE));
      match reader.read(&mut piece[..room.max(1)]) {
        Ok(0) => break,
        Ok(count) => {
          let keep = count.min(usize::try_from(remaining).unwrap_or(usize::MAX));
          if keep > 0 {
            let pipe = shared.lock();
            // A full answer is the whole rest of the title: keep the pipe bounded, as the old path did.
            let mut pipe = if status == 206 {
              pipe
            } else {
              shared
                .ready
                .wait_while(pipe, |pipe| pipe.unread > k && !pipe.cancel)
                .unwrap_or_else(PoisonError::into_inner)
            };
            if pipe.cancel {
              return None;
            }
            pipe
              .pieces
              .push_back(Bytes::copy_from_slice(&piece[..keep]));
            pipe.unread += keep as u64;
            drop(pipe);
            shared.ready.notify_all();
            remaining -= keep as u64;
          }
          if keep < count {
            break;
          }
        }
        // The range is complete: the error only hit the closing of its body.
        Err(_) if remaining == 0 => break,
        Err(err) => {
          failure = Some(err.to_string());
          break;
        }
      }
    }
    let got = end - pos - remaining;
    tracing::info!(
      start = pos,
      end,
      status,
      ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
      "stream: chunk"
    );
    pos += got;
    if let Some(message) = failure {
      return Some(PipeState::Failed(message));
    }
    // A range that stops short without an error counts as empty, so a trickle of tiny ones ends.
    let wanted = (end - began_at).min(PIPE_PIECE as u64);
    empties = if got < wanted { empties + 1 } else { 0 };
    if empties >= 2 {
      return Some(PipeState::Failed("empty ranges".to_string()));
    }
  }
}

/// Reader of `[start, total)` made of bounded ranges of `k` bytes; `first` is the already opened first one.
/// Without it, the producer thread opens it and nothing is waited for here.
fn chunked_reader(
  first: Option<Reply>,
  start: u64,
  total: u64,
  k: u64,
  open: OpenRange,
  runtime: Handle,
) -> io::Result<ChunkedReader> {
  let shared = Arc::new(Shared {
    pipe: Mutex::new(Pipe {
      pieces: VecDeque::new(),
      unread: 0,
      state: PipeState::Open,
      cancel: false,
    }),
    ready: Condvar::new(),
    k,
  });
  let producer = Arc::clone(&shared);
  std::thread::Builder::new()
    .name("riff-stream-chunks".to_string())
    .spawn(move || {
      let guard = FailOnDrop(Arc::clone(&producer));
      if let Some(state) = produce(&producer, first, start, total, &open, &runtime) {
        producer.finish(state);
      }
      drop(guard);
    })?;
  Ok(ChunkedReader { shared })
}

/// Opens `[start, total)` through bounded ranges of `k` bytes. The first one is opened here, on the
/// calling thread.
fn chunked_fetch(
  open: OpenRange,
  start: u64,
  total: u64,
  k: u64,
  runtime: &Handle,
) -> io::Result<Box<dyn Read + Send>> {
  if start >= total {
    return Ok(Box::new(io::empty()));
  }
  let reply = runtime
    .block_on(open(start, (start + k).min(total)))
    .map_err(|err| {
      tracing::warn!(error = %redact_urls(&err), "stream opening rejected");
      io::Error::other(err)
    })?;
  tracing::info!(start, status = reply.status(), "stream: range opened");
  if reply.status() == 206 {
    return Ok(Box::new(chunked_reader(
      Some(reply),
      start,
      total,
      k,
      open,
      runtime.clone(),
    )?));
  }
  // A server that ignores the range answers 200 with the whole file: read it as one body.
  let resume = Resume {
    reopen: Box::new(move |offset| open(offset, total)),
    backoff: RECONNECT_BACKOFF.to_vec(),
  };
  resumable_reader(reply, start, runtime, Some(resume))
}

/// Whether `url` points at googlevideo, the only host known to cut slowly read connections. This only
/// picks the reading mode; the proxy's own check stays the only guard.
fn is_googlevideo(url: &str) -> bool {
  Url::parse(url)
    .ok()
    .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
    .is_some_and(|host| host == "googlevideo.com" || host.ends_with(".googlevideo.com"))
}

/// Chunk size to use for `url`, when its size is known.
fn chunk_for(url: &str, len: Option<u64>) -> Option<u64> {
  (len.is_some() && is_googlevideo(url)).then_some(CHUNK_BYTES)
}

/// Range reads through the core's `audio-proxy`.
pub struct CoreRangeFetcher {
  core: Arc<Core>,
  url: String,
  len: Option<u64>,
  /// Chunk size when the range is read as bounded chunks.
  chunk: Option<u64>,
  runtime: Handle,
}

fn proxy_params(url: &str, range: Option<String>) -> Params {
  let headers = range.map_or_else(Vec::new, |range| vec![("range".to_string(), range)]);
  Params {
    query: HashMap::from([("url".to_string(), url.to_string())]),
    headers: HeaderLite::new(headers),
    ..Params::default()
  }
}

pub(crate) async fn proxy_call(
  core: &Arc<Core>,
  method: Method,
  url: &str,
  range: Option<String>,
) -> Result<Reply, String> {
  match dispatch::call(core, method, PROXY_PATH, proxy_params(url, range)).await {
    Some(Ok(reply)) => Ok(reply),
    Some(Err(err)) => Err(err.to_string()),
    None => Err("route audio-proxy absente".to_string()),
  }
}

/// Size announced by the YouTube URL: avoids a round trip.
fn len_from_url(url: &str) -> Option<u64> {
  Url::parse(url)
    .ok()?
    .query_pairs()
    .find(|(key, _)| key == "clen")
    .and_then(|(_, value)| value.parse().ok())
}

impl CoreRangeFetcher {
  /// Prepares playback of `url` and looks up its size, needed for seeking.
  pub async fn open(core: Arc<Core>, url: String) -> Self {
    let mut len = len_from_url(&url);
    if len.is_none()
      && let Ok(Reply::Stream {
        status, headers, ..
      }) = proxy_call(&core, Method::Head, &url, None).await
    {
      len = total_len(status, &headers);
    }
    if len.is_none()
      && let Ok(Reply::Stream {
        status, headers, ..
      }) = proxy_call(&core, Method::Get, &url, Some("bytes=0-0".to_string())).await
    {
      len = total_len(status, &headers);
    }
    let chunk = chunk_for(&url, len);
    Self {
      core,
      url,
      len,
      chunk,
      runtime: Handle::current(),
    }
  }
}

fn range_header(start: u64, end: Option<u64>) -> String {
  match end {
    Some(end) => format!("bytes={start}-{}", end.saturating_sub(1)),
    None => format!("bytes={start}-"),
  }
}

impl CoreRangeFetcher {
  fn opener(&self) -> OpenRange {
    let (core, url) = (Arc::clone(&self.core), self.url.clone());
    Arc::new(move |from, to| {
      let (core, url) = (Arc::clone(&core), url.clone());
      Box::pin(async move {
        proxy_call(&core, Method::Get, &url, Some(range_header(from, Some(to)))).await
      })
    })
  }

  /// The same resource, keeping its first bytes. `None` when it is not read by ranges.
  fn keeping(&self) -> Option<Arc<KeptFetcher>> {
    let (chunk, len) = (self.chunk?, self.len?);
    let runtime = self.runtime.clone();
    Some(Arc::new(KeptFetcher::new(
      self.opener(),
      len,
      chunk,
      KEPT_BYTES,
      runtime,
    )))
  }
}

impl RangeFetcher for CoreRangeFetcher {
  fn fetch(&self, start: u64, end: Option<u64>) -> io::Result<Box<dyn Read + Send>> {
    if let (Some(chunk), Some(len)) = (self.chunk, self.len) {
      let total = end.unwrap_or(len).min(len);
      return chunked_fetch(self.opener(), start, total, chunk, &self.runtime);
    }
    let range = range_header(start, end);
    let reply = self
      .runtime
      .block_on(proxy_call(&self.core, Method::Get, &self.url, Some(range)))
      .map_err(|err| {
        tracing::warn!(error = %redact_urls(&err), "stream opening rejected");
        io::Error::other(err)
      })?;
    tracing::info!(start, status = reply.status(), "stream: range opened");
    let (core, url) = (Arc::clone(&self.core), self.url.clone());
    let resume = Resume {
      reopen: Box::new(move |offset| {
        let (core, url) = (Arc::clone(&core), url.clone());
        Box::pin(async move {
          proxy_call(&core, Method::Get, &url, Some(range_header(offset, end))).await
        })
      }),
      backoff: RECONNECT_BACKOFF.to_vec(),
    };
    resumable_reader(reply, start, &self.runtime, Some(resume)).inspect_err(|err| {
      tracing::warn!(error = %redact_urls(&err.to_string()), "unusable stream response");
    })
  }

  fn len(&self) -> Option<u64> {
    self.len
  }
}

/// Bytes a prepared track keeps in memory.
const KEPT_BYTES: usize = 512 << 10;
/// Most an opening may take beyond that. A passage in the middle of a track, such as an extract of a blind test, is
/// reached from the start of the file, fragment by fragment: all of it is asked for again, about 1 MB a minute.
const KEPT_OPENING: usize = 4 << 20;
/// Read past what the opening used, on every request but the last: a voice may read a little further.
const KEPT_SLACK: usize = 64 << 10;
/// Kept bytes left under which the rest of the passage is asked for, so that it is there when they run out.
const KEPT_LEAD: usize = 384 << 10;

/// Bytes of one request while they are recorded.
struct Taken {
  start: u64,
  bytes: Vec<u8>,
  /// The stream ended there.
  complete: bool,
}

struct Recording {
  taken: Vec<Taken>,
  /// Bytes to hold in the end, unless the opening alone took more.
  budget: usize,
  /// Budget left.
  left: usize,
  /// Reader of the latest request the voice has dropped, with the index of its bytes.
  tail: Option<(usize, Box<dyn Read + Send>)>,
  /// A request was answered in full: a later range would be read from the start of the file.
  unranged: bool,
}

impl Recording {
  fn push(&mut self, index: usize, data: &[u8]) {
    let count = data.len().min(self.left);
    if let Some(taken) = self.taken.get_mut(index) {
      taken.bytes.extend_from_slice(&data[..count]);
      self.left -= count;
    }
  }

  fn complete(&mut self, index: usize) {
    if let Some(taken) = self.taken.get_mut(index) {
      taken.complete = true;
    }
  }
}

struct Block {
  start: u64,
  bytes: Bytes,
  complete: bool,
  /// Where the listening goes on.
  passage: bool,
}

#[derive(Default)]
struct Kept {
  recording: Option<Recording>,
  blocks: Vec<Block>,
}

fn lock_kept(kept: &Mutex<Kept>) -> MutexGuard<'_, Kept> {
  kept.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ranged reads that keep the bytes of a first opening, played for nothing, and give them to the next one.
///
/// Records until [`KeptFetcher::finish`], then serves. A block is given back once the reading has passed it.
pub(crate) struct KeptFetcher {
  open: OpenRange,
  total: u64,
  chunk: u64,
  runtime: Handle,
  kept: Arc<Mutex<Kept>>,
}

impl KeptFetcher {
  fn new(open: OpenRange, total: u64, chunk: u64, budget: usize, runtime: Handle) -> Self {
    let kept = Arc::new(Mutex::new(Kept {
      recording: Some(Recording {
        taken: Vec::new(),
        budget,
        left: budget.max(KEPT_OPENING),
        tail: None,
        unranged: false,
      }),
      blocks: Vec::new(),
    }));
    let seen = Arc::clone(&kept);
    let open: OpenRange = Arc::new(move |from, to| {
      let (reply, seen) = (open(from, to), Arc::clone(&seen));
      Box::pin(async move {
        let reply = reply.await;
        if reply.as_ref().is_ok_and(|reply| reply.status() != 206)
          && let Some(recording) = &mut lock_kept(&seen).recording
        {
          recording.unranged = true;
        }
        reply
      })
    });
    Self {
      open,
      total,
      chunk,
      runtime,
      kept,
    }
  }

  /// Reads on from the reader the voice left, `most` bytes at most, within the budget.
  fn extend(&self, most: usize) {
    let tail = lock_kept(&self.kept)
      .recording
      .as_mut()
      .and_then(|recording| recording.tail.take());
    let Some((index, mut reader)) = tail else {
      return;
    };
    let mut piece = vec![0u8; PIPE_PIECE];
    let mut read = 0;
    loop {
      let left = lock_kept(&self.kept)
        .recording
        .as_ref()
        .map_or(0, |recording| recording.left);
      let room = left.min(most - read).min(PIPE_PIECE);
      if room == 0 {
        return;
      }
      // Without the lock: the network is waited for here.
      let count = reader.read(&mut piece[..room]);
      let mut kept = lock_kept(&self.kept);
      let Some(recording) = &mut kept.recording else {
        return;
      };
      match count {
        Ok(0) => return recording.complete(index),
        Ok(count) => {
          recording.push(index, &piece[..count]);
          read += count;
        }
        Err(_) => return,
      }
    }
  }

  /// End of the opening played for nothing: the budget left, a quarter of it at least, goes to the passage, then
  /// nothing more is recorded.
  pub(crate) fn finish(&self) {
    let passage = lock_kept(&self.kept)
      .recording
      .as_mut()
      .and_then(|recording| {
        let used = recording.taken.iter().map(|taken| taken.bytes.len()).sum();
        let budget = recording.budget;
        recording.left = budget.saturating_sub(used).max(budget / 4);
        recording.tail.as_ref().map(|(index, _)| *index)
      });
    self.extend(usize::MAX);
    let mut kept = lock_kept(&self.kept);
    let Some(recording) = kept.recording.take() else {
      return;
    };
    if !recording.unranged {
      kept.blocks = recording
        .taken
        .into_iter()
        .enumerate()
        .filter(|(_, taken)| !taken.bytes.is_empty())
        .map(|(index, taken)| Block {
          start: taken.start,
          bytes: taken.bytes.into(),
          complete: taken.complete,
          passage: passage == Some(index),
        })
        .collect();
    }
    drop(kept);
    // Its reader, if any, is closed without the lock.
    drop(recording.tail);
  }

  /// Bytes held.
  pub(crate) fn kept_len(&self) -> usize {
    lock_kept(&self.kept)
      .blocks
      .iter()
      .map(|block| block.bytes.len())
      .sum()
  }

  /// The kept bytes from `start`, followed by the network. `None` when `start` is in no block.
  fn served(&self, start: u64, total: u64) -> Option<Served> {
    let kept = lock_kept(&self.kept);
    let end_of = |block: &Block| block.start + block.bytes.len() as u64;
    let block = kept
      .blocks
      .iter()
      .filter(|block| block.start <= start && start < end_of(block))
      .max_by_key(|block| end_of(block))?;
    let from = end_of(block).min(total);
    let to = usize::try_from(from.saturating_sub(start)).ok()?;
    let skipped = usize::try_from(start - block.start).ok()?;
    Some(Served {
      head: block.bytes.slice(skipped..skipped + to),
      block: block.start,
      passage: block.passage,
      from,
      total: if block.complete { from } else { total },
      rest: None,
      released: false,
      open: Arc::clone(&self.open),
      chunk: self.chunk,
      runtime: self.runtime.clone(),
      kept: Arc::clone(&self.kept),
    })
  }
}

impl Drop for KeptFetcher {
  fn drop(&mut self) {
    // An opening that failed leaves a reader whose thread holds `kept`: neither would ever end.
    let recording = lock_kept(&self.kept).recording.take();
    drop(recording);
  }
}

impl RangeFetcher for KeptFetcher {
  fn fetch(&self, start: u64, end: Option<u64>) -> io::Result<Box<dyn Read + Send>> {
    let total = end.unwrap_or(self.total).min(self.total);
    let recording = lock_kept(&self.kept).recording.is_some();
    if recording {
      self.extend(KEPT_SLACK);
    } else if let Some(mut served) = self.served(start, total) {
      served.ask_ahead();
      return Ok(Box::new(served));
    }
    let inner = chunked_fetch(
      Arc::clone(&self.open),
      start,
      total,
      self.chunk,
      &self.runtime,
    )?;
    let mut kept = lock_kept(&self.kept);
    let Some(recording) = &mut kept.recording else {
      return Ok(inner);
    };
    recording.tail = None;
    recording.taken.push(Taken {
      start,
      bytes: Vec::new(),
      complete: false,
    });
    Ok(Box::new(Recorder {
      inner: Some(inner),
      index: recording.taken.len() - 1,
      kept: Arc::clone(&self.kept),
    }))
  }

  fn len(&self) -> Option<u64> {
    Some(self.total)
  }
}

/// Reader that records what goes through it.
struct Recorder {
  inner: Option<Box<dyn Read + Send>>,
  index: usize,
  kept: Arc<Mutex<Kept>>,
}

impl Read for Recorder {
  fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
    let Some(inner) = &mut self.inner else {
      return Ok(0);
    };
    let count = inner.read(buffer)?;
    if let Some(recording) = &mut lock_kept(&self.kept).recording {
      if count == 0 && !buffer.is_empty() {
        recording.complete(self.index);
      }
      recording.push(self.index, &buffer[..count]);
    }
    Ok(count)
  }
}

impl Drop for Recorder {
  fn drop(&mut self) {
    let inner = self.inner.take();
    if let Some(recording) = &mut lock_kept(&self.kept).recording {
      recording.tail = inner.map(|inner| (self.index, inner));
    }
  }
}

/// Kept bytes, then the network from where they end.
struct Served {
  head: Bytes,
  /// Start of the block `head` is cut from.
  block: u64,
  passage: bool,
  /// Where the network takes over, and where it stops.
  from: u64,
  total: u64,
  rest: Option<Box<dyn Read + Send>>,
  released: bool,
  open: OpenRange,
  chunk: u64,
  runtime: Handle,
  kept: Arc<Mutex<Kept>>,
}

impl Served {
  /// Opens the rest on the producer thread, without waiting for it.
  fn open_rest(&mut self) -> io::Result<()> {
    if self.rest.is_none() {
      self.rest = Some(if self.from < self.total {
        Box::new(chunked_reader(
          None,
          self.from,
          self.total,
          self.chunk,
          Arc::clone(&self.open),
          self.runtime.clone(),
        )?)
      } else {
        Box::new(io::empty())
      });
    }
    Ok(())
  }

  /// The rest is asked for before it is needed. Only the passage is expected to be read to its end: another
  /// block waits for less than its slack to be left, which the opening never reaches.
  fn ask_ahead(&mut self) {
    let lead = if self.passage {
      KEPT_LEAD
    } else {
      KEPT_SLACK / 4
    };
    // A thread that cannot start now is asked for again at the junction, which reports it.
    if self.head.len() <= lead {
      let _ = self.open_rest();
    }
  }

  fn release(&mut self) {
    if std::mem::replace(&mut self.released, true) {
      return;
    }
    let (passage, start) = (self.passage, self.block);
    lock_kept(&self.kept)
      .blocks
      .retain(|block| !passage && (block.passage || block.start != start));
  }
}

impl Read for Served {
  fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
    if buffer.is_empty() {
      return Ok(0);
    }
    if !self.head.is_empty() {
      let count = buffer.len().min(self.head.len());
      self.head.copy_to_slice(&mut buffer[..count]);
      self.ask_ahead();
      return Ok(count);
    }
    self.open_rest()?;
    self.head = Bytes::new();
    self.release();
    match &mut self.rest {
      Some(rest) => rest.read(buffer),
      None => Ok(0),
    }
  }
}

/// Time the opening played for nothing may take.
const WARM_TIMEOUT: Duration = Duration::from_secs(30);

/// A track resolved before it is asked for.
#[derive(Debug, Clone)]
pub struct Prepared {
  pub playable: Playable,
  /// Expiry of its address, in Unix seconds.
  pub expires: Option<u64>,
}

fn expire_of(url: &str) -> Option<u64> {
  Url::parse(url)
    .ok()?
    .query_pairs()
    .find(|(key, _)| key == "expire")
    .and_then(|(_, value)| value.parse().ok())
}

/// Bytes a source holds from having been prepared.
pub(crate) fn kept_len(source: &Source) -> usize {
  match source {
    Source::Http(fetcher) => (&**fetcher as &dyn Any)
      .downcast_ref::<KeptFetcher>()
      .map_or(0, KeptFetcher::kept_len),
    _ => 0,
  }
}

/// Plays the opening of `kept` for nothing. A thread of its own: it blocks on the network, and closing the
/// app must not wait for it. A panic there only drops the sender.
async fn warm_kept(kept: Arc<KeptFetcher>, start: Duration) -> Result<(), ResolveError> {
  let (done, warmed) = tokio::sync::oneshot::channel();
  std::thread::Builder::new()
    .name("riff-prepare".to_string())
    .spawn(move || {
      let source = Source::Http(Arc::clone(&kept) as Arc<dyn RangeFetcher>);
      let result = riff_audio::warm(&source, start).map(|()| kept.finish());
      let _ = done.send(result.is_ok());
    })
    .map_err(|_| "Could not prepare the track")?;
  match tokio::time::timeout(WARM_TIMEOUT, warmed).await {
    Ok(Ok(true)) => Ok(()),
    _ => Err("Could not prepare the track".into()),
  }
}

/// [`resolve_source`], then the opening of the stream from `start`, whose bytes stay in memory. Only a host
/// read by ranges keeps bytes: any other source is only resolved.
///
/// # Errors
/// Those of [`resolve_source`], or a stream that does not open.
pub(crate) async fn prepare_source(
  backend: Arc<Backend>,
  track: Track,
  options: ResolveOptions,
  start: Duration,
) -> Result<Prepared, ResolveError> {
  let resolution = resolve_source(backend, track, options.clone());
  let mut playable = tokio::time::timeout(options.timeout(), resolution)
    .await
    .unwrap_or_else(|_| Err("Stream request timed out".into()))?;
  let mut expires = None;
  if let Source::Http(fetcher) = &playable.source
    && let Some(core) = (&**fetcher as &dyn Any).downcast_ref::<CoreRangeFetcher>()
  {
    expires = expire_of(&core.url);
    if let Some(kept) = core.keeping() {
      warm_kept(Arc::clone(&kept), start).await?;
      playable.source = Source::Http(kept);
    }
  }
  Ok(Prepared { playable, expires })
}

/// File path of a local track: plain path or `file:` URL.
#[must_use]
pub fn local_path(track: &Track) -> Option<PathBuf> {
  let raw = track
    .path
    .as_deref()
    .or_else(|| track.extra.get("filePath").and_then(Value::as_str))
    .or(track.url.as_deref())
    .filter(|raw| !raw.is_empty())?;
  if raw.starts_with("file:") {
    return Url::parse(raw).ok()?.to_file_path().ok();
  }
  (!raw.contains("://")).then(|| PathBuf::from(raw))
}

/// Stream resolution settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveOptions {
  pub platform: String,
  pub quality: String,
  /// Last resort of a retry. A SoundCloud track then gives its MP3 rather than HLS.
  pub force_yt_dlp: bool,
  /// Ignores the cache and any ongoing resolution, without dropping the direct resolution (`fresh=1`).
  pub fresh: bool,
  /// The last network check failed: a cached file goes before the chosen video.
  pub offline: bool,
  /// File of a track kept offline: played without asking anything.
  pub saved: Option<PathBuf>,
  /// A track kept offline that is not saved, with a saved one behind it: not waited for long.
  pub short: bool,
}

impl ResolveOptions {
  /// Longest wait for this resolution.
  #[must_use]
  pub const fn timeout(&self) -> Duration {
    if self.short {
      SHORT_TIMEOUT
    } else {
      RESOLVE_TIMEOUT
    }
  }
}

/// Platform used to resolve a track. The track's platform takes precedence: a playlist mixes YouTube and
/// SoundCloud, and the SoundCloud session must not pass a YouTube Music track off as SoundCloud,
/// Deezer or iTunes (empty URL, `youtu.be` link).
#[must_use]
pub fn effective_platform(track: &Track, session_platform: &str) -> String {
  match track
    .platform
    .as_deref()
    .filter(|platform| !platform.is_empty())
  {
    Some(platform) => platform.to_string(),
    None
      if session_platform == "soundcloud"
        && !track
          .url
          .as_deref()
          .unwrap_or_default()
          .contains("youtube.com") =>
    {
      "soundcloud".to_string()
    }
    None => session_platform.to_string(),
  }
}

/// Parameters of `/api/stream-info`.
#[must_use]
pub fn stream_info_query(track: &Track, options: &ResolveOptions) -> HashMap<String, String> {
  let text = |value: &Option<String>| value.clone().unwrap_or_default();
  let url = text(&track.url);
  let platform = effective_platform(track, &options.platform);
  let search = track
    .search_query
    .clone()
    .filter(|query| !query.is_empty())
    .unwrap_or_else(
      || match track.artist.as_deref().filter(|artist| !artist.is_empty()) {
        Some(artist) => format!("{artist} - {}", track.title.as_deref().unwrap_or("")),
        None => track.title.clone().unwrap_or_default(),
      },
    );
  let mut query = HashMap::from([
    ("url".to_string(), url),
    ("id".to_string(), text(&track.id)),
    ("platform".to_string(), platform),
    ("title".to_string(), text(&track.title)),
    ("artist".to_string(), text(&track.artist)),
    (
      "duration".to_string(),
      track.duration.unwrap_or(0.0).to_string(),
    ),
    ("quality".to_string(), options.quality.clone()),
    ("q".to_string(), search),
  ]);
  if options.force_yt_dlp {
    query.insert("forceYtDlp".to_string(), "1".to_string());
  }
  if options.fresh {
    query.insert("fresh".to_string(), "1".to_string());
  }
  query
}

fn text_error(err: BackendError) -> String {
  err.to_string()
}

async fn source_of_local_url(backend: &Backend, url: &str) -> Result<Source, String> {
  match backend.resolve_url(url).await.map_err(text_error)? {
    Reply::File { path, .. } => Ok(Source::File(path)),
    other => Err(format!("HTTP {}", other.status())),
  }
}

/// Versions can be chosen for an online track that is not from SoundCloud.
#[must_use]
pub fn has_versions(track: &Track, platform: &str) -> bool {
  !track.is_local()
    && !is_soundcloud(track, platform)
    && track
      .title
      .as_deref()
      .is_some_and(|title| !title.is_empty())
}

pub(crate) fn is_soundcloud(track: &Track, platform: &str) -> bool {
  track.platform.as_deref().unwrap_or(platform) == "soundcloud"
    || track
      .url
      .as_deref()
      .is_some_and(|url| url.contains("soundcloud.com"))
}

/// Track without a YouTube ID (album, mix, trending): the core would race with SoundCloud and
/// could return a SoundCloud stream for a YouTube track. The YouTube ID is searched for first.
#[must_use]
pub fn needs_youtube_lookup(track: &Track, platform: &str) -> bool {
  let known = track.id.as_deref().is_some_and(is_youtube_id)
    || track
      .url
      .as_deref()
      .is_some_and(|url| url.contains("youtube.com/watch"));
  !is_soundcloud(track, platform)
    && !known
    && track
      .title
      .as_deref()
      .is_some_and(|title| !title.is_empty())
}

/// The YouTube video of `track`, when it is known without searching.
#[must_use]
pub fn video_of(track: &Track, session_platform: &str) -> Option<String> {
  if track.is_local() {
    return None;
  }
  if let Some(chosen) = track.chosen_video() {
    return Some(chosen.to_string());
  }
  if is_soundcloud(track, session_platform) {
    return None;
  }
  let platform = effective_platform(track, session_platform);
  let id = track
    .id
    .as_deref()
    .filter(|id| matches!(platform.as_str(), "youtube" | "ytmusic") && is_youtube_id(id));
  id.map(str::to_string).or_else(|| {
    let url = Url::parse(track.url.as_deref()?).ok()?;
    let watch = url.path() == "/watch"
      && url
        .host_str()
        .is_some_and(|host| host == "youtube.com" || host.ends_with(".youtube.com"));
    watch
      .then(|| url.query_pairs().find(|(key, _)| key == "v"))
      .flatten()
      .map(|(_, id)| id.into_owned())
      .filter(|id| is_youtube_id(id))
  })
}

/// Search of the track on YouTube Music: "artist - title".
#[must_use]
pub fn search_text(track: &Track) -> String {
  match track.artist.as_deref().filter(|artist| !artist.is_empty()) {
    Some(artist) => format!("{artist} - {}", track.title.as_deref().unwrap_or("")),
    None => track.title.clone().unwrap_or_default(),
  }
}

/// ID of the result of `/api/search` that is this track, if any.
fn matching_video(track: &Track, body: &Value) -> Option<String> {
  let found = best_match(
    track.title.as_deref().unwrap_or(""),
    &strip_youtube_topic(track.artist.as_deref().unwrap_or("")),
    track.duration.unwrap_or(0.0),
    body["tracks"].as_array()?,
  )?;
  found["id"]
    .as_str()
    .filter(|id| is_youtube_id(id))
    .map(str::to_string)
}

/// YouTube Music video of the track (`preloadNextTrackStream`).
pub(crate) async fn youtube_id_of(backend: &Backend, track: &Track) -> Option<String> {
  let params = HashMap::from([
    ("q".to_string(), search_text(track)),
    ("platform".to_string(), "ytmusic".to_string()),
    ("limit".to_string(), "10".to_string()),
  ]);
  let Reply::Json { body, .. } = backend.call("/api/search", params, None).await.ok()? else {
    return None;
  };
  matching_video(track, &body)
}

/// Track to resolve when the user chose a video: that video alone. No name: the core would serve a cached or
/// downloaded file of the song, or search for another video.
#[must_use]
pub fn chosen_lookup(track: &Track) -> Option<Track> {
  let id = track.chosen_video()?;
  Some(Track {
    id: Some(id.to_string()),
    url: Some(format!("https://www.youtube.com/watch?v={id}")),
    title: None,
    artist: None,
    search_query: None,
    ..track.clone()
  })
}

/// ID and address to download or share: those of the chosen video, if any.
#[must_use]
pub fn online_address(track: &Track) -> (Option<String>, Option<String>) {
  let chosen = chosen_lookup(track);
  let track = chosen.as_ref().unwrap_or(track);
  (track.id.clone(), track.url.clone())
}

/// Why a track has no source.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
  /// Sources answered, none of their results is this track: trying again changes nothing.
  #[error("Not found on YouTube Music")]
  NotFound,
  /// Age or account: trying again changes nothing.
  #[error("YouTube plays this track to signed-in users only")]
  SignedIn,
  /// Removed or private.
  #[error("No longer available on YouTube")]
  Gone,
  /// The connection is refused, not the track: any other request to YouTube would be too.
  #[error("YouTube refuses this connection")]
  Refused,
  /// Message shown to the user.
  #[error("{0}")]
  Failed(String),
}

impl From<String> for ResolveError {
  fn from(message: String) -> Self {
    Self::Failed(message)
  }
}

impl From<&str> for ResolveError {
  fn from(message: &str) -> Self {
    Self::Failed(message.to_string())
  }
}

/// Failure a new attempt would not change, from the `kind` of the response.
fn refusal_of(body: &Value) -> Option<ResolveError> {
  match body["kind"].as_str()? {
    "notFound" => Some(ResolveError::NotFound),
    "signedIn" => Some(ResolveError::SignedIn),
    "gone" => Some(ResolveError::Gone),
    "refused" => Some(ResolveError::Refused),
    _ => None,
  }
}

async fn stream_info(
  backend: &Backend,
  track: &Track,
  options: &ResolveOptions,
) -> Result<Value, String> {
  match backend
    .call("/api/stream-info", stream_info_query(track, options), None)
    .await
    .map_err(text_error)?
  {
    Reply::Json { body, .. } => Ok(body),
    _ => {
      tracing::warn!("resolution: stream-info response without JSON");
      Err("Could not load audio stream".to_string())
    }
  }
}

/// What a resolution gives to the engine.
#[derive(Debug, Clone)]
pub struct Playable {
  pub source: Source,
  /// Integrated loudness announced with the stream, in LKFS.
  pub loudness: Option<f64>,
}

impl From<Source> for Playable {
  fn from(source: Source) -> Self {
    Self {
      source,
      loudness: None,
    }
  }
}

fn announced_loudness(body: &Value) -> Option<f64> {
  body["loudness"].as_f64().and_then(crate::loudness::valid)
}

/// Resolves the source of a track (`playTrack`).
///
/// # Errors
/// Why the track cannot be played ([`ResolveError`]), or the message shown to the user.
pub async fn resolve_source(
  backend: Arc<Backend>,
  track: Track,
  options: ResolveOptions,
) -> Result<Playable, ResolveError> {
  // A damaged file is replayed by a fresh resolution, or by `yt-dlp`.
  if !options.fresh
    && !options.force_yt_dlp
    && let Some(path) = &options.saved
    && std::fs::metadata(path).is_ok_and(|meta| meta.len() > MIN_AUDIO_BYTES)
  {
    return Ok(Source::File(path.clone()).into());
  }
  if track.is_local() {
    return local_path(&track)
      .map(|path| Source::File(path).into())
      .ok_or_else(|| "File missing from library".into());
  }
  if options.offline
    && let Some(source) = cached_source(&backend, &track).await
  {
    return Ok(source.into());
  }
  // Video removed, or no network: the track is resolved as if nothing was chosen, downloads included.
  if let Some(chosen) = chosen_lookup(&track) {
    match try_chosen(resolve_online(&backend, &chosen, options.clone())).await {
      Some(Ok(found)) => return Ok(found),
      Some(Err(refused)) => {
        let cached = cached_source(&backend, &track).await;
        return cached.map(Playable::from).ok_or(refused);
      }
      None => {}
    }
  }
  if let Some(source) = cached_source(&backend, &track).await {
    return Ok(source.into());
  }
  let mut lookup = track.clone();
  if !options.force_yt_dlp
    && needs_youtube_lookup(&track, &options.platform)
    && let Some(id) = youtube_id_of(&backend, &track).await
  {
    lookup.url = Some(format!("https://www.youtube.com/watch?v={id}"));
    lookup.id = Some(id);
  }
  resolve_online(&backend, &lookup, options).await
}

async fn cached_source(backend: &Backend, track: &Track) -> Option<Source> {
  let id = track
    .id
    .as_deref()
    .filter(|id| track.is_cached && !id.is_empty())?;
  let query = HashMap::from([("id".to_string(), clean_track_id(id))]);
  match backend.call("/api/local-track", query, None).await {
    Ok(Reply::File { path, .. }) => Some(Source::File(path)),
    _ => None,
  }
}

/// `None`: the chosen video failed, or did not answer within [`CHOSEN_TIMEOUT`]. A refused connection is returned as
/// such: the next resolution would get the same answer.
async fn try_chosen<T>(
  attempt: impl Future<Output = Result<T, ResolveError>>,
) -> Option<Result<T, ResolveError>> {
  let reason = match tokio::time::timeout(CHOSEN_TIMEOUT, attempt).await {
    Ok(Ok(found)) => return Some(Ok(found)),
    Ok(Err(ResolveError::Refused)) => return Some(Err(ResolveError::Refused)),
    Ok(Err(error)) => redact_urls(&error.to_string()).to_string(),
    Err(_) => "timed out".to_string(),
  };
  tracing::warn!(reason, "chosen version unavailable");
  None
}

async fn resolve_online(
  backend: &Arc<Backend>,
  lookup: &Track,
  mut options: ResolveOptions,
) -> Result<Playable, ResolveError> {
  loop {
    let body = stream_info(backend, lookup, &options).await?;
    if let Some(error) = refusal_of(&body) {
      return Err(error);
    }
    match source_of_body(backend, &body, options.fresh).await {
      Err(failure) => {
        let hls = body["isHls"].as_bool() == Some(true);
        options = match (next_try(&options, &failure, hls), failure) {
          (Some(options), _) => options,
          (None, Failure::Expired) => return Err("Could not load audio stream".into()),
          (None, Failure::Message(message)) => return Err(message.into()),
        };
      }
      Ok(source) => {
        return Ok(Playable {
          source,
          loudness: announced_loudness(&body),
        });
      }
    }
  }
}

/// How to ask once more for a stream that did not open, `None` when asking again cannot help.
fn next_try(options: &ResolveOptions, failure: &Failure, hls: bool) -> Option<ResolveOptions> {
  match failure {
    // The cached signed URL has expired: a single fresh resolution.
    Failure::Expired if !options.fresh => Some(ResolveOptions {
      fresh: true,
      ..options.clone()
    }),
    // `forceYtDlp` makes SoundCloud give its MP3 instead of HLS segments.
    _ if hls && !options.force_yt_dlp => Some(ResolveOptions {
      force_yt_dlp: true,
      ..options.clone()
    }),
    _ => None,
  }
}

enum Failure {
  Expired,
  Message(String),
}

impl From<String> for Failure {
  fn from(message: String) -> Self {
    Self::Message(message)
  }
}

fn hls_failure(err: HlsError) -> Failure {
  match err {
    HlsError::Expired => Failure::Expired,
    HlsError::Encrypted => Failure::Message(err.to_string()),
    other => {
      tracing::warn!(error = %redact_urls(&other.to_string()), "HLS playback not possible");
      Failure::Message("Could not load audio stream".to_string())
    }
  }
}

/// Source described by a `stream-info` response.
async fn source_of_body(backend: &Backend, body: &Value, fresh: bool) -> Result<Source, Failure> {
  if body["success"].as_bool() != Some(true) {
    return Err(Failure::Message(
      body["error"]
        .as_str()
        .unwrap_or("Failed to extract audio stream")
        .to_string(),
    ));
  }
  let stream_url = body["streamUrl"].as_str().unwrap_or("");
  if body["isLocal"].as_bool() == Some(true) {
    return Ok(source_of_local_url(backend, &local_url(stream_url)).await?);
  }
  let raw = body["rawStreamUrl"]
    .as_str()
    .filter(|raw| !raw.is_empty())
    .ok_or_else(|| {
      tracing::warn!("resolution: rawStreamUrl missing from the response");
      Failure::Message("Could not load audio stream".to_string())
    })?;
  if body["isHls"].as_bool() == Some(true) {
    return hls::open(&backend.core, raw, fresh)
      .await
      .map_err(hls_failure);
  }
  let fetcher = CoreRangeFetcher::open(Arc::clone(&backend.core), raw.to_string()).await;
  Ok(Source::Http(Arc::new(fetcher)))
}

#[cfg(test)]
mod tests {
  use super::*;
  use iced::futures::stream;
  use std::io::Write as _;
  use std::time::Instant;

  fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
      .enable_all()
      .build()
      .unwrap()
  }

  fn read_all(mut reader: Box<dyn Read + Send>) -> Vec<u8> {
    let mut out = Vec::new();
    reader.read_to_end(&mut out).unwrap();
    out
  }

  fn stream_reply(status: u16, chunks: Vec<&'static [u8]>) -> Reply {
    Reply::Stream {
      status,
      headers: Vec::new(),
      body: stream::iter(
        chunks
          .into_iter()
          .map(|chunk| Ok(Bytes::from_static(chunk))),
      )
      .boxed(),
    }
  }

  fn imported() -> Track {
    Track {
      id: Some("dz_42".to_string()),
      title: Some("Midnight City".to_string()),
      artist: Some("M83 - Topic".to_string()),
      duration: Some(244.0),
      platform: Some("deezer".to_string()),
      is_cached: true,
      ..Track::default()
    }
  }

  #[test]
  fn a_wrong_first_result_is_refused() {
    let wrong = serde_json::json!({ "id": "aaaaaaaaaaa", "title": "Midnight City (nightcore)", "artist": "Someone", "duration": 180 });
    let right = serde_json::json!({ "id": "bbbbbbbbbbb", "title": "Midnight City", "artist": "M83", "duration": 243 });
    let found =
      |tracks: Vec<&Value>| matching_video(&imported(), &serde_json::json!({ "tracks": tracks }));
    assert_eq!(found(vec![&wrong, &right]).as_deref(), Some("bbbbbbbbbbb"));
    assert_eq!(found(vec![&wrong]), None);
    assert_eq!(found(vec![]), None);
  }

  #[test]
  fn a_chosen_version_is_asked_alone() {
    let mut track = imported();
    assert!(chosen_lookup(&track).is_none());
    track
      .extra
      .insert("chosenVideoId".to_string(), "not an id".into());
    assert!(chosen_lookup(&track).is_none());
    track
      .extra
      .insert("chosenVideoId".to_string(), "ccccccccccc".into());
    let lookup = chosen_lookup(&track).unwrap();
    let options = ResolveOptions {
      platform: "ytmusic".to_string(),
      quality: "high".to_string(),
      force_yt_dlp: false,
      fresh: false,
      offline: false,
      saved: None,
      short: false,
    };
    let query = stream_info_query(&lookup, &options);
    assert_eq!(query["id"], "ccccccccccc");
    assert_eq!(query["url"], "https://www.youtube.com/watch?v=ccccccccccc");
    // Without a name, the core cannot serve a cached or downloaded file of the song, nor search another one.
    for key in ["title", "artist", "q"] {
      assert_eq!(query[key], "", "{key}");
    }
  }

  #[tokio::test(start_paused = true)]
  async fn a_chosen_video_that_does_not_answer_leaves_time_to_the_usual_search() {
    let started = tokio::time::Instant::now();
    let found: Option<Result<(), ResolveError>> = try_chosen(std::future::pending()).await;
    assert_eq!(found, None);
    assert_eq!(started.elapsed(), Duration::from_secs(8));
    assert!(RESOLVE_TIMEOUT - started.elapsed() >= Duration::from_secs(14));
  }

  #[test]
  fn an_hls_stream_that_does_not_open_is_asked_once_more_as_a_file() {
    let asked = ResolveOptions {
      platform: "soundcloud".to_string(),
      quality: "high".to_string(),
      force_yt_dlp: false,
      fresh: false,
      offline: false,
      saved: None,
      short: false,
    };
    let broken = Failure::Message("Could not load audio stream".to_string());
    let file = next_try(&asked, &broken, true).expect("the MP3");
    assert!(file.force_yt_dlp);
    assert_eq!(next_try(&file, &broken, true), None, "one fallback");
    assert_eq!(
      next_try(&asked, &broken, false),
      None,
      "nothing else behind a file"
    );
    // An expired address first: the same stream, resolved again.
    let fresh = next_try(&asked, &Failure::Expired, true).expect("fresh");
    assert!(fresh.fresh && !fresh.force_yt_dlp);
    let file = next_try(&fresh, &Failure::Expired, true).expect("the MP3");
    assert!(file.force_yt_dlp);
    assert_eq!(next_try(&file, &Failure::Expired, true), None);
    assert_eq!(next_try(&fresh, &Failure::Expired, false), None);
  }

  #[test]
  fn the_loudness_of_a_response_is_checked() {
    let of = |loudness: Value| announced_loudness(&serde_json::json!({ "loudness": loudness }));
    assert_eq!(of((-10.51).into()), Some(-10.51));
    for hostile in ["-10".into(), Value::Null, 500.into(), 1e308.into()] {
      assert_eq!(of(hostile), None);
    }
    assert_eq!(announced_loudness(&serde_json::json!({})), None);
  }

  #[test]
  fn each_kind_of_refusal_is_its_own_error() {
    let of = |kind: Value| refusal_of(&serde_json::json!({ "success": false, "kind": kind }));
    assert_eq!(of("notFound".into()), Some(ResolveError::NotFound));
    assert_eq!(of("signedIn".into()), Some(ResolveError::SignedIn));
    assert_eq!(of("gone".into()), Some(ResolveError::Gone));
    assert_eq!(of("refused".into()), Some(ResolveError::Refused));
    for other in ["network".into(), "other".into(), Value::Null, 3.into()] {
      assert_eq!(of(other), None);
    }
  }

  #[tokio::test]
  async fn a_refused_chosen_video_is_not_resolved_a_second_time() {
    let refused = std::future::ready(Err::<(), _>(ResolveError::Refused));
    assert_eq!(try_chosen(refused).await, Some(Err(ResolveError::Refused)));
    let gone = std::future::ready(Err::<(), _>(ResolveError::Gone));
    assert_eq!(try_chosen(gone).await, None);
  }

  #[test]
  fn a_stream_reply_reads_across_chunks() {
    let runtime = runtime();
    let reader = reply_reader(
      stream_reply(206, vec![b"ab", b"", b"cd"]),
      10,
      runtime.handle(),
    )
    .unwrap();
    assert_eq!(read_all(reader), b"abcd");
  }

  #[test]
  fn a_server_that_ignores_the_range_is_skipped_to_the_offset() {
    let runtime = runtime();
    let reader =
      reply_reader(stream_reply(200, vec![b"ab", b"cdef"]), 3, runtime.handle()).unwrap();
    assert_eq!(read_all(reader), b"def");
  }

  #[test]
  fn an_error_inside_the_stream_reaches_the_reader() {
    let runtime = runtime();
    let reply = Reply::Stream {
      status: 200,
      headers: Vec::new(),
      body: stream::iter(vec![Err(CoreError::Upstream {
        host: "h".to_string(),
        status: None,
      })])
      .boxed(),
    };
    let mut reader = reply_reader(reply, 0, runtime.handle()).unwrap();
    assert!(reader.read(&mut [0; 4]).is_err());
  }

  fn cut_error() -> CoreError {
    CoreError::Upstream {
      host: "h".to_string(),
      status: None,
    }
  }

  /// Reply of `data` from `offset` that dies after `cut` bytes, or ends cleanly when `cut` is `None`.
  fn served(data: &'static [u8], offset: u64, cut: Option<usize>) -> Reply {
    let rest = &data[offset as usize..];
    let items: Vec<Result<Bytes, CoreError>> = match cut {
      Some(cut) => vec![Ok(Bytes::from_static(&rest[..cut])), Err(cut_error())],
      None => vec![Ok(Bytes::from_static(rest))],
    };
    Reply::Stream {
      status: 206,
      headers: Vec::new(),
      body: stream::iter(items).boxed(),
    }
  }

  /// Resume whose answers come from `answer(call_index, offset)`; offsets asked are recorded.
  fn scripted(
    asked: &Arc<std::sync::Mutex<Vec<u64>>>,
    answer: impl Fn(usize, u64) -> Reply + Send + Sync + 'static,
  ) -> Resume {
    let asked = Arc::clone(asked);
    Resume {
      reopen: Box::new(move |offset| {
        let mut asked = asked.lock().unwrap();
        asked.push(offset);
        let reply = answer(asked.len() - 1, offset);
        Box::pin(async move { Ok(reply) })
      }),
      backoff: vec![Duration::from_millis(1); 2],
    }
  }

  #[test]
  fn a_body_cut_mid_stream_resumes_at_the_right_offset() {
    const DATA: &[u8] = b"0123456789abcdef";
    let runtime = runtime();
    let asked = Arc::default();
    let resume = scripted(&asked, |_, offset| served(DATA, offset, None));
    let reader =
      resumable_reader(served(DATA, 0, Some(6)), 0, runtime.handle(), Some(resume)).unwrap();
    assert_eq!(read_all(reader), DATA);
    assert_eq!(*asked.lock().unwrap(), vec![6]);
  }

  #[test]
  fn a_resume_after_a_seek_uses_the_absolute_offset() {
    const DATA: &[u8] = b"0123456789abcdef";
    let runtime = runtime();
    let asked = Arc::default();
    let resume = scripted(&asked, |_, offset| served(DATA, offset, None));
    let reader =
      resumable_reader(served(DATA, 4, Some(3)), 4, runtime.handle(), Some(resume)).unwrap();
    assert_eq!(read_all(reader), &DATA[4..]);
    assert_eq!(*asked.lock().unwrap(), vec![7]);
  }

  #[test]
  fn an_expired_url_is_not_retried() {
    const DATA: &[u8] = b"0123456789";
    let runtime = runtime();
    let asked = Arc::default();
    let resume = scripted(&asked, |_, _| Reply::Stream {
      status: 502,
      headers: vec![("x-upstream-status".to_string(), "403".to_string())],
      body: stream::empty().boxed(),
    });
    let mut reader =
      resumable_reader(served(DATA, 0, Some(4)), 0, runtime.handle(), Some(resume)).unwrap();
    let mut out = Vec::new();
    assert!(reader.read_to_end(&mut out).is_err());
    assert_eq!(out, b"0123");
    assert_eq!(asked.lock().unwrap().len(), 1);
  }

  #[test]
  fn reconnections_stop_after_two_failures() {
    const DATA: &[u8] = b"0123456789";
    let runtime = runtime();
    let asked = Arc::default();
    let resume = scripted(&asked, |_, offset| served(DATA, offset, Some(0)));
    let mut reader =
      resumable_reader(served(DATA, 0, Some(4)), 0, runtime.handle(), Some(resume)).unwrap();
    assert!(reader.read_to_end(&mut Vec::new()).is_err());
    assert_eq!(*asked.lock().unwrap(), vec![4, 4]);
  }

  #[test]
  fn a_resume_cut_before_the_skipped_bytes_end_still_stops_after_two_failures() {
    const DATA: &[u8] = b"0123456789";
    let runtime = runtime();
    let asked = Arc::default();
    // The server ignores the range (200 from byte 0) and dies before reaching the offset.
    // Bounded script: a regression fails on the count instead of looping forever.
    let resume = scripted(&asked, |call, offset| {
      if call < 5 {
        Reply::Stream {
          status: 200,
          headers: Vec::new(),
          body: stream::iter(vec![Ok(Bytes::from_static(&DATA[..2])), Err(cut_error())]).boxed(),
        }
      } else {
        served(DATA, offset, Some(0))
      }
    });
    let mut reader =
      resumable_reader(served(DATA, 0, Some(4)), 0, runtime.handle(), Some(resume)).unwrap();
    assert!(reader.read_to_end(&mut Vec::new()).is_err());
    assert_eq!(*asked.lock().unwrap(), vec![4, 4]);
  }

  #[test]
  fn a_server_error_while_reconnecting_is_retried() {
    const DATA: &[u8] = b"0123456789";
    let runtime = runtime();
    let asked = Arc::default();
    let resume = scripted(&asked, |call, offset| {
      if call == 0 {
        Reply::Stream {
          status: 502,
          headers: Vec::new(),
          body: stream::empty().boxed(),
        }
      } else {
        served(DATA, offset, None)
      }
    });
    let reader =
      resumable_reader(served(DATA, 0, Some(5)), 0, runtime.handle(), Some(resume)).unwrap();
    assert_eq!(read_all(reader), DATA);
    assert_eq!(asked.lock().unwrap().len(), 2);
  }

  #[test]
  fn a_cut_stream_resumes_before_the_audio_ring_runs_dry() {
    const DATA: &[u8] = b"0123456789abcdef";
    let runtime = runtime();
    let asked = Arc::default();
    let mut resume = scripted(&asked, |_, offset| served(DATA, offset, None));
    resume.backoff = RECONNECT_BACKOFF.to_vec();
    let reader =
      resumable_reader(served(DATA, 0, Some(6)), 0, runtime.handle(), Some(resume)).unwrap();
    let start = Instant::now();
    assert_eq!(read_all(reader), DATA);
    // The audio ring (riff-audio engine `BUFFER_SECONDS`) holds 0.25 s. The bound sits below the 500 ms step of the old
    // first wait, not on the 250 ms of the ring: the only thing the test tells apart is "retried at once" from "waited a
    // backoff step", which a loaded machine cannot blur short of a 450 ms stall. The first step being zero is checked below.
    assert!(
      start.elapsed() < RECONNECT_BACKOFF[1].saturating_sub(Duration::from_millis(50)),
      "the reconnection waited a backoff step"
    );
  }

  #[test]
  fn the_backoff_is_immediate_first_and_keeps_the_outage_tolerance() {
    assert_eq!(RECONNECT_BACKOFF[0], Duration::ZERO);
    assert!(RECONNECT_BACKOFF.iter().sum::<Duration>() >= Duration::from_millis(2500));
  }

  #[test]
  fn a_server_that_cuts_after_a_few_bytes_still_runs_out_of_attempts() {
    static DATA: [u8; 300_000] = [7; 300_000];
    let runtime = runtime();
    let asked = Arc::default();
    // Bounded script: a regression fails on the count instead of looping forever.
    let resume = scripted(&asked, |call, offset| {
      served(&DATA, offset, (call < 10).then_some(1))
    });
    let mut reader =
      resumable_reader(served(&DATA, 0, Some(1)), 0, runtime.handle(), Some(resume)).unwrap();
    assert!(reader.read_to_end(&mut Vec::new()).is_err());
    assert_eq!(asked.lock().unwrap().len(), 2);
  }

  // ---- bounded ranges ----

  type Asked = Arc<Mutex<Vec<(u64, u64)>>>;
  const TEN: &[u8] = b"0123456789";

  fn mt_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
      .worker_threads(1)
      .enable_all()
      .build()
      .unwrap()
  }

  /// 206 reply with `keep` bytes of `[a, b)`, then an error when `cut`; `Content-Range` unless `header` is false.
  fn partial(data: &'static [u8], a: u64, b: u64, keep: usize, cut: bool, header: bool) -> Reply {
    let part = &data[a as usize..b as usize][..keep];
    let mut items = vec![Ok(Bytes::from_static(part))];
    if cut {
      items.push(Err(cut_error()));
    }
    let headers = if header {
      vec![(
        "content-range".to_string(),
        format!("bytes {a}-{}/{}", b - 1, data.len()),
      )]
    } else {
      Vec::new()
    };
    Reply::Stream {
      status: 206,
      headers,
      body: stream::iter(items).boxed(),
    }
  }

  fn whole(data: &'static [u8], a: u64, b: u64) -> Reply {
    partial(data, a, b, (b - a) as usize, false, true)
  }

  fn refused(status: u16, upstream: Option<&str>) -> Reply {
    Reply::Stream {
      status,
      headers: upstream
        .map(|status| vec![("x-upstream-status".to_string(), status.to_string())])
        .unwrap_or_default(),
      body: stream::empty().boxed(),
    }
  }

  /// `OpenRange` whose answers come from `answer(call_index, start, end)`; ranges asked are recorded.
  fn scripted_open(
    asked: &Asked,
    answer: impl Fn(usize, u64, u64) -> Reply + Send + Sync + 'static,
  ) -> OpenRange {
    let asked = Arc::clone(asked);
    Arc::new(move |a, b| {
      let mut asked = asked.lock().unwrap();
      asked.push((a, b));
      let reply = answer(asked.len() - 1, a, b);
      Box::pin(async move { Ok(reply) })
    })
  }

  fn plain(asked: &Asked) -> OpenRange {
    scripted_open(asked, |_, a, b| whole(TEN, a, b))
  }

  fn drain(mut reader: impl Read) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let failed = reader.read_to_end(&mut out).is_err();
    (out, failed)
  }

  /// Bytes where an offset or a lost byte shows.
  fn noise(len: usize) -> &'static [u8] {
    let mut state = 0x2545_F491u32;
    let bytes: Vec<u8> = (0..len)
      .map(|_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
      })
      .collect();
    bytes.leak()
  }

  fn kept_over(
    data: &'static [u8],
    budget: usize,
    chunk: u64,
    runtime: &tokio::runtime::Runtime,
    asked: &Asked,
  ) -> Arc<KeptFetcher> {
    let open = scripted_open(asked, move |_, a, b| whole(data, a, b));
    Arc::new(KeptFetcher::new(
      open,
      data.len() as u64,
      chunk,
      budget,
      runtime.handle().clone(),
    ))
  }

  /// One opening as a voice does it: the header, then `len` bytes of the passage at `at`.
  fn opening(kept: &KeptFetcher, at: u64, len: usize) {
    let mut piece = vec![0u8; 700];
    kept.fetch(0, None).unwrap().read_exact(&mut piece).unwrap();
    let mut passage = kept.fetch(at, None).unwrap();
    passage.read_exact(&mut vec![0u8; len]).unwrap();
  }

  #[test]
  fn a_passage_reached_from_the_start_of_the_file_is_kept_whole() {
    let runtime = mt_runtime();
    let data = noise(600_000);
    let budget = 100_000;
    let asked = Asked::default();
    let kept = kept_over(data, budget, 16_384, &runtime, &asked);
    let read = 400_000;
    let opening = || {
      let mut bytes = vec![0u8; read];
      let mut reader = kept.fetch(0, None).unwrap();
      reader.read_exact(&mut bytes).unwrap();
      assert!(bytes == data[..read]);
      reader
    };
    drop(opening());
    kept.finish();
    assert_eq!(kept.kept_len(), read + budget / 4);
    let before = asked.lock().unwrap().len();
    let mut rest = opening();
    let again = asked.lock().unwrap()[before..].to_vec();
    assert!(
      again
        .iter()
        .all(|range| range.0 >= (read + budget / 4) as u64),
      "{again:?}"
    );
    let mut end = Vec::new();
    rest.read_to_end(&mut end).unwrap();
    assert!(end == data[read..]);
  }

  #[test]
  fn kept_bytes_then_the_network_give_the_file_from_any_start() {
    let runtime = mt_runtime();
    let data = noise(300_000);
    let budget = 100_000;
    let passage = 100_000u64;
    let in_header = 700 + KEPT_SLACK as u64;
    for start in [
      0,
      1,
      699,
      in_header - 1,
      in_header,
      passage - 1,
      passage,
      passage + 1,
      passage + 20_000,
      passage + (budget - KEPT_SLACK - 700) as u64 - 1,
      passage + (budget - KEPT_SLACK - 700) as u64,
      250_000,
      299_999,
    ] {
      let kept = kept_over(data, budget, 16_384, &runtime, &Asked::default());
      opening(&kept, passage, 2_000);
      kept.finish();
      assert_eq!(kept.kept_len(), budget);
      let (out, failed) = drain(kept.fetch(start, None).unwrap());
      assert!(!failed, "start {start}");
      assert_eq!(out.len(), data.len() - start as usize, "start {start}");
      assert!(out == data[start as usize..], "start {start}");
    }
  }

  #[test]
  fn the_budget_holds_and_the_rest_is_asked_before_the_junction() {
    let runtime = mt_runtime();
    let data = noise(2 << 20);
    let asked = Asked::default();
    let kept = kept_over(data, KEPT_BYTES, CHUNK_BYTES, &runtime, &asked);
    opening(&kept, 600_000, 3_000);
    kept.finish();
    assert_eq!(kept.kept_len(), KEPT_BYTES);
    let end = 600_000 + (KEPT_BYTES - 700 - KEPT_SLACK) as u64;
    asked.lock().unwrap().clear();
    // What the opening reads again asks nothing.
    let mut piece = vec![0u8; 700];
    kept.fetch(0, None).unwrap().read_exact(&mut piece).unwrap();
    let mut passage = kept.fetch(600_000, None).unwrap();
    passage.read_exact(&mut vec![0u8; 3_000]).unwrap();
    assert_eq!(*asked.lock().unwrap(), vec![]);
    // Far before the junction, the rest is on its way.
    let near = (end - 600_000) as usize - KEPT_LEAD;
    passage.read_exact(&mut vec![0u8; near]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while asked.lock().unwrap().is_empty() && Instant::now() < deadline {
      std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
      asked.lock().unwrap().first(),
      Some(&(end, end + CHUNK_BYTES))
    );
    // Past the junction, the blocks are given back.
    passage.read_exact(&mut vec![0u8; KEPT_LEAD + 1]).unwrap();
    assert_eq!(kept.kept_len(), 0);
  }

  #[test]
  fn a_listening_that_goes_on_in_another_block_asks_its_rest_in_time() {
    let runtime = mt_runtime();
    let data = noise(300_000);
    let asked = Asked::default();
    let kept = kept_over(data, 100_000, 16_384, &runtime, &asked);
    opening(&kept, 100_000, 2_000);
    kept.finish();
    asked.lock().unwrap().clear();
    let end = 700 + KEPT_SLACK;
    let mut header = kept.fetch(0, None).unwrap();
    let mut out = vec![0u8; end - KEPT_SLACK / 4];
    header.read_exact(&mut out).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while asked.lock().unwrap().is_empty() && Instant::now() < deadline {
      std::thread::sleep(Duration::from_millis(5));
    }
    let first = asked.lock().unwrap().first().copied();
    assert_eq!(first, Some((end as u64, end as u64 + 16_384)));
    out.extend(drain(header).0);
    assert!(out == data);
  }

  #[test]
  fn a_title_shorter_than_the_budget_is_kept_whole() {
    let runtime = mt_runtime();
    let data = noise(50_000);
    let asked = Asked::default();
    let kept = kept_over(data, KEPT_BYTES, 16_384, &runtime, &asked);
    opening(&kept, 20_000, 100);
    kept.finish();
    asked.lock().unwrap().clear();
    let (out, failed) = drain(kept.fetch(20_000, None).unwrap());
    assert!(!failed);
    assert!(out == data[20_000..]);
    assert_eq!(*asked.lock().unwrap(), vec![]);
  }

  #[test]
  fn a_server_without_ranges_keeps_nothing() {
    let runtime = mt_runtime();
    let open: OpenRange = Arc::new(|_, _| {
      Box::pin(async {
        Ok(Reply::Stream {
          status: 200,
          headers: Vec::new(),
          body: stream::iter([Ok(Bytes::from_static(TEN))]).boxed(),
        })
      })
    });
    let kept = KeptFetcher::new(open, 10, 4, 8, runtime.handle().clone());
    read_all(kept.fetch(2, None).unwrap());
    kept.finish();
    assert_eq!(kept.kept_len(), 0);
    assert_eq!(read_all(kept.fetch(3, None).unwrap()), TEN[3..]);
  }

  #[test]
  fn a_network_lost_after_the_kept_bytes_fails_after_them() {
    let runtime = mt_runtime();
    let data = noise(200_000);
    let asked = Asked::default();
    let open = scripted_open(&asked, move |_, a, b| {
      if a >= 30_000 {
        refused(403, None)
      } else {
        whole(data, a, b)
      }
    });
    let kept = KeptFetcher::new(open, 200_000, 10_000, 30_000, runtime.handle().clone());
    let mut first = kept.fetch(0, None).unwrap();
    first.read_exact(&mut [0u8; 100]).unwrap();
    drop(first);
    kept.finish();
    let (out, failed) = drain(kept.fetch(0, None).unwrap());
    assert!(failed);
    assert!(out == data[..30_000]);
  }

  /// The fragmented m4a of the `riff-audio` fixtures.
  fn fragmented() -> &'static [u8] {
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../riff-audio/tests/data/hls/");
    ["init.mp4", "seg0.m4s", "seg1.m4s", "seg2.m4s", "seg3.m4s"]
      .iter()
      .flat_map(|name| std::fs::read(format!("{data}{name}")).unwrap())
      .collect::<Vec<u8>>()
      .leak()
  }

  #[test]
  fn a_prepared_stream_opens_in_the_middle_without_a_request() {
    let runtime = mt_runtime();
    let data = fragmented();
    let asked = Asked::default();
    let middle = Duration::from_millis(1500);
    let decode = |source: &Source| {
      let mut decoder = riff_audio::decode::Decoder::open(source).unwrap();
      decoder.seek(middle).unwrap();
      let mut out = Vec::new();
      while decoder.next_block(&mut out).unwrap().is_some() {}
      out
    };
    let kept = kept_over(data, KEPT_BYTES, CHUNK_BYTES, &runtime, &asked);
    runtime
      .block_on(warm_kept(Arc::clone(&kept), middle))
      .unwrap();
    // What the opening costs without preparation, then with it.
    let without = asked.lock().unwrap().len();
    asked.lock().unwrap().clear();
    let source = Source::Http(Arc::clone(&kept) as Arc<dyn RangeFetcher>);
    riff_audio::warm(&source, middle).unwrap();
    let with = asked.lock().unwrap().len();
    println!("requests at the opening: {without} without, {with} prepared");
    assert!(without >= 2, "{without}");
    assert_eq!(with, 0);
    assert!(decode(&source) == decode(&Source::from(data.to_vec())));
  }

  #[test]
  fn dropping_an_unfinished_recording_ends_its_producer() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let kept = kept_over(noise(100_000), KEPT_BYTES, 4_096, &runtime, &asked);
    let mut reader = kept.fetch(0, None).unwrap();
    reader.read_exact(&mut [0u8; 10]).unwrap();
    drop(reader);
    drop(kept);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Arc::strong_count(&asked) > 1 && Instant::now() < deadline {
      std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(Arc::strong_count(&asked), 1);
  }

  #[test]
  fn an_opening_that_fails_is_reported() {
    let runtime = mt_runtime();
    let kept = kept_over(
      noise(5_000),
      KEPT_BYTES,
      CHUNK_BYTES,
      &runtime,
      &Asked::default(),
    );
    assert!(runtime.block_on(warm_kept(kept, Duration::ZERO)).is_err());
  }

  #[test]
  fn the_expiry_of_an_address_is_read() {
    assert_eq!(
      expire_of("https://a.googlevideo.com/v?expire=17&x=1"),
      Some(17)
    );
    assert_eq!(expire_of("https://a.googlevideo.com/v"), None);
  }

  #[test]
  fn bounded_ranges_cover_the_title_exactly() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let reader = chunked_fetch(plain(&asked), 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(read_all(reader), TEN);
    assert_eq!(*asked.lock().unwrap(), vec![(0, 4), (4, 8), (8, 10)]);
  }

  #[test]
  fn each_range_is_drained_at_network_speed_whatever_the_reader_pace() {
    let runtime = mt_runtime();
    let opened = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let drained = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let (o, d) = (Arc::clone(&opened), Arc::clone(&drained));
    let open: OpenRange = Arc::new(move |a, b| {
      o.lock().unwrap().push(Instant::now());
      let d = Arc::clone(&d);
      let end = stream::once(async move {
        d.lock().unwrap().push(Instant::now());
      })
      .filter_map(|()| async { None::<Result<Bytes, CoreError>> });
      let Reply::Stream {
        status,
        headers,
        body,
      } = whole(TEN, a, b)
      else {
        unreachable!()
      };
      Box::pin(async move {
        Ok(Reply::Stream {
          status,
          headers,
          body: body.chain(end).boxed(),
        })
      })
    });
    let mut reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    let mut out = Vec::new();
    let mut byte = [0u8; 1];
    while reader.read(&mut byte).unwrap() == 1 {
      out.push(byte[0]);
      std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(out, TEN);
    let (opened, drained) = (opened.lock().unwrap(), drained.lock().unwrap());
    assert_eq!(opened.len(), 3);
    assert_eq!(drained.len(), 3);
    for (open, done) in opened.iter().zip(drained.iter()) {
      assert!(done.duration_since(*open) < Duration::from_millis(50));
    }
  }

  fn first_of(
    open: &OpenRange,
    runtime: &tokio::runtime::Runtime,
    start: u64,
    k: u64,
    total: u64,
  ) -> Reply {
    runtime
      .block_on(open(start, (start + k).min(total)))
      .unwrap()
  }

  #[test]
  fn back_pressure_stops_the_producer_between_ranges() {
    static BIG: [u8; 40] = [9; 40];
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |_, a, b| whole(&BIG, a, b));
    let first = first_of(&open, &runtime, 0, 4, 40);
    let reader = chunked_reader(Some(first), 0, 40, 4, open, runtime.handle().clone()).unwrap();
    // Wait for the condition (two ranges buffered), not for a fixed delay; the deadline only bounds a hang.
    let deadline = Instant::now() + Duration::from_secs(10);
    while reader.unread() < 8 {
      assert!(
        Instant::now() < deadline,
        "the producer never buffered two ranges"
      );
      std::thread::yield_now();
    }
    // A producer that ignored the back-pressure would ask a third range within this grace period.
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(asked.lock().unwrap().len(), 2);
    assert_eq!(reader.unread(), 8);
    assert_eq!(read_all(Box::new(reader)), &BIG[..]);
  }

  #[test]
  fn a_body_cut_inside_a_range_resumes_with_a_bounded_range() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      let keep = (b - a) as usize;
      if call == 1 {
        partial(TEN, a, b, 2, true, true)
      } else {
        partial(TEN, a, b, keep, false, true)
      }
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(read_all(reader), TEN);
    assert_eq!(
      *asked.lock().unwrap(),
      vec![(0, 4), (4, 8), (6, 8), (8, 10)]
    );
  }

  #[test]
  fn a_server_that_answers_in_full_takes_the_old_path() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |_, _, _| {
      stream_reply(200, vec![b"012", b"3456789"])
    });
    let reader = chunked_fetch(open, 3, 10, 4, runtime.handle()).unwrap();
    assert_eq!(read_all(reader), &TEN[3..]);
    assert_eq!(asked.lock().unwrap().len(), 1);
  }

  #[test]
  fn a_content_range_starting_elsewhere_fails_after_the_delivered_bytes() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      let mut reply = whole(TEN, a, b);
      if call == 1
        && let Reply::Stream { headers, .. } = &mut reply
      {
        *headers = vec![("content-range".to_string(), "bytes 5-7/10".to_string())];
      }
      reply
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(drain(reader), (b"0123".to_vec(), true));
  }

  #[test]
  fn a_missing_content_range_is_accepted_and_a_short_range_moves_the_next_one() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      let keep = if call == 1 { 2 } else { (b - a) as usize };
      partial(TEN, a, b, keep, false, false)
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(read_all(reader), TEN);
    assert_eq!(*asked.lock().unwrap(), vec![(0, 4), (4, 8), (6, 10)]);
  }

  #[test]
  fn two_empty_ranges_in_a_row_fail() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      let keep = if call == 0 { (b - a) as usize } else { 0 };
      partial(TEN, a, b, keep, false, true)
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(drain(reader), (b"0123".to_vec(), true));
    assert_eq!(asked.lock().unwrap().len(), 3);
  }

  #[test]
  fn a_full_answer_on_a_later_range_is_read_once_to_the_end() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      if call == 0 {
        whole(TEN, a, b)
      } else {
        stream_reply(200, vec![b"0123", b"456789"])
      }
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(read_all(reader), TEN);
    assert_eq!(asked.lock().unwrap().len(), 2);
  }

  #[test]
  fn a_full_answer_on_a_later_range_keeps_the_pipe_bounded() {
    static BIG: [u8; 40] = [7; 40];
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      if call == 0 {
        whole(&BIG, a, b)
      } else {
        stream_reply(200, BIG.chunks(4).collect())
      }
    });
    let first = first_of(&open, &runtime, 0, 4, 40);
    let reader = chunked_reader(Some(first), 0, 40, 4, open, runtime.handle().clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while reader.unread() < 8 {
      assert!(
        Instant::now() < deadline,
        "the full answer never reached the pipe"
      );
      std::thread::yield_now();
    }
    // Without back-pressure the whole 40-byte answer would land in the pipe within this grace period.
    std::thread::sleep(Duration::from_millis(50));
    assert!(reader.unread() <= 8, "unread = {}", reader.unread());
    assert_eq!(read_all(Box::new(reader)), &BIG[..]);
  }

  #[test]
  fn short_clean_ranges_in_a_row_fail() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      let keep = if call == 0 { (b - a) as usize } else { 1 };
      partial(TEN, a, b, keep, false, true)
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    let (out, failed) = drain(reader);
    assert!(failed);
    assert_eq!(out, b"012345");
    assert_eq!(asked.lock().unwrap().len(), 3);
  }

  #[test]
  fn an_error_after_a_complete_range_is_not_a_failure() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      if a >= b {
        refused(416, None)
      } else {
        partial(TEN, a, b, (b - a) as usize, call == 1, true)
      }
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(drain(reader), (TEN.to_vec(), false));
  }

  #[test]
  fn an_expired_url_on_a_later_range_fails_without_retry() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      if call == 0 {
        whole(TEN, a, b)
      } else {
        refused(502, Some("403"))
      }
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(drain(reader), (b"0123".to_vec(), true));
    assert_eq!(asked.lock().unwrap().len(), 2);
  }

  #[test]
  fn a_416_past_the_start_is_a_clean_end() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      if call == 0 {
        whole(TEN, a, b)
      } else {
        refused(416, None)
      }
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    assert_eq!(drain(reader), (b"0123".to_vec(), false));
  }

  #[test]
  fn the_first_range_starts_at_the_offset_and_nothing_is_asked_past_the_end() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let reader = chunked_fetch(plain(&asked), 5, 10, 4, runtime.handle()).unwrap();
    assert_eq!(read_all(reader), &TEN[5..]);
    assert_eq!(asked.lock().unwrap()[0], (5, 9));
    let none = Asked::default();
    let reader = chunked_fetch(plain(&none), 10, 10, 4, runtime.handle()).unwrap();
    assert_eq!(read_all(reader), b"");
    assert!(none.lock().unwrap().is_empty());
  }

  #[test]
  fn dropping_the_reader_stops_the_producer() {
    static BIG: [u8; 100] = [1; 100];
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |_, a, b| whole(&BIG, a, b));
    let reader = chunked_fetch(Arc::clone(&open), 0, 100, 4, runtime.handle()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    drop(reader);
    let asked_at_drop = asked.lock().unwrap().len();
    let deadline = Instant::now() + Duration::from_secs(1);
    while Arc::strong_count(&open) > 1 && Instant::now() < deadline {
      std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
      Arc::strong_count(&open),
      1,
      "the producer thread is still alive"
    );
    assert_eq!(asked.lock().unwrap().len(), asked_at_drop);
  }

  #[test]
  fn a_panicking_producer_fails_the_reader_instead_of_hanging_it() {
    let runtime = mt_runtime();
    let asked = Asked::default();
    let open = scripted_open(&asked, |call, a, b| {
      assert!(call < 1, "simulated panic");
      whole(TEN, a, b)
    });
    let reader = chunked_fetch(open, 0, 10, 4, runtime.handle()).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(drain(reader)));
    // Keep the runtime alive while waiting.
    let result = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(result, (b"0123".to_vec(), true));
    drop(runtime);
  }

  #[test]
  fn only_googlevideo_hosts_are_chunked_and_only_with_a_known_size() {
    assert!(is_googlevideo(
      "https://rr5---sn-x.googlevideo.com/videoplayback?a=1"
    ));
    assert!(is_googlevideo("https://GoogleVideo.com/x"));
    assert!(!is_googlevideo("https://evilgooglevideo.com/x"));
    assert!(!is_googlevideo("https://googlevideo.com.evil.net/x"));
    assert!(!is_googlevideo("not a url"));
    let url = "https://rr5---sn-x.googlevideo.com/videoplayback";
    assert_eq!(chunk_for(url, Some(1)), Some(CHUNK_BYTES));
    assert_eq!(chunk_for(url, None), None);
    assert_eq!(chunk_for("https://cdn.example.com/a", Some(1)), None);
  }

  #[test]
  fn a_file_reply_honours_its_range() {
    let dir = crate::test_temp::TempDir::new("app-stream");
    let path = dir.join("a.bin");
    File::create(&path)
      .unwrap()
      .write_all(b"0123456789")
      .unwrap();
    let runtime = runtime();
    let ranged = Reply::File {
      path: path.clone(),
      mime: String::new(),
      range: Some((2, 4)),
    };
    assert_eq!(
      read_all(reply_reader(ranged, 2, runtime.handle()).unwrap()),
      b"234"
    );
    let whole = Reply::File {
      path,
      mime: String::new(),
      range: None,
    };
    assert_eq!(
      read_all(reply_reader(whole, 7, runtime.handle()).unwrap()),
      b"789"
    );
  }

  #[test]
  fn an_error_status_or_a_text_reply_gives_an_error() {
    let runtime = runtime();
    assert!(reply_reader(stream_reply(502, vec![]), 0, runtime.handle()).is_err());
    let text = Reply::Text {
      status: 200,
      text: String::new(),
    };
    assert!(reply_reader(text, 0, runtime.handle()).is_err());
  }

  #[test]
  fn the_total_size_comes_from_the_range_then_the_length() {
    let headers = |list: &[(&str, &str)]| -> Vec<(String, String)> {
      list
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
    };
    assert_eq!(
      total_len(
        206,
        &headers(&[("Content-Range", "bytes 0-0/1234"), ("content-length", "1")])
      ),
      Some(1234)
    );
    assert_eq!(
      total_len(200, &headers(&[("content-length", "99")])),
      Some(99)
    );
    assert_eq!(total_len(206, &headers(&[("content-length", "1")])), None);
    assert_eq!(total_len(200, &headers(&[("content-length", "0")])), None);
    assert_eq!(
      total_len(206, &headers(&[("content-range", "bytes 0-0/*")])),
      None
    );
  }

  #[test]
  fn the_youtube_url_gives_the_size_without_a_request() {
    assert_eq!(
      len_from_url("https://x.googlevideo.com/videoplayback?a=1&clen=4242&b=2"),
      Some(4242)
    );
    assert_eq!(len_from_url("https://x/y"), None);
  }

  #[test]
  fn a_local_track_opens_a_path_or_a_file_url() {
    let path = Track {
      path: Some("D:\\m\\a.mp3".into()),
      ..Track::default()
    };
    assert_eq!(local_path(&path), Some(PathBuf::from("D:\\m\\a.mp3")));
    // `to_file_path` depends on the OS: a drive path only makes sense on Windows.
    let (file_url, file_path) = if cfg!(windows) {
      ("file:///D:/m/a%20b.mp3", "D:\\m\\a b.mp3")
    } else {
      ("file:///m/a%20b.mp3", "/m/a b.mp3")
    };
    let url = Track {
      url: Some(file_url.into()),
      ..Track::default()
    };
    assert_eq!(local_path(&url), Some(PathBuf::from(file_path)));
    let web = Track {
      url: Some("https://x/a.mp3".into()),
      ..Track::default()
    };
    assert_eq!(local_path(&web), None);
    assert_eq!(local_path(&Track::default()), None);
  }

  fn options(platform: &str, force: bool) -> ResolveOptions {
    ResolveOptions {
      platform: platform.to_string(),
      quality: "medium".to_string(),
      force_yt_dlp: force,
      fresh: false,
      offline: false,
      saved: None,
      short: false,
    }
  }

  #[test]
  fn the_stream_query_matches_riff() {
    let track = Track {
      id: Some("a".into()),
      url: Some("https://www.youtube.com/watch?v=a".into()),
      title: Some("T".into()),
      artist: Some("A".into()),
      duration: Some(12.0),
      platform: Some("ytmusic".into()),
      ..Track::default()
    };
    let query = stream_info_query(&track, &options("soundcloud", false));
    assert_eq!(query["platform"], "ytmusic");
    assert_eq!(query["q"], "A - T");
    assert_eq!(query["duration"], "12");
    assert_eq!(query["quality"], "medium");
    assert!(!query.contains_key("forceYtDlp"));
    assert_eq!(
      stream_info_query(&track, &options("ytmusic", true))["forceYtDlp"],
      "1"
    );
  }

  #[test]
  fn a_fresh_resolution_writes_fresh_and_not_force_yt_dlp() {
    let track = Track {
      id: Some("a".into()),
      ..Track::default()
    };
    let fresh = ResolveOptions {
      fresh: true,
      ..options("ytmusic", false)
    };
    let query = stream_info_query(&track, &fresh);
    assert_eq!(query["fresh"], "1");
    assert!(!query.contains_key("forceYtDlp"));
    let plain = stream_info_query(&track, &options("ytmusic", false));
    assert!(!plain.contains_key("fresh"));
  }

  #[test]
  fn a_soundcloud_session_keeps_soundcloud_for_non_youtube_tracks() {
    let track = Track {
      id: Some("a".into()),
      search_query: Some("cherche".into()),
      ..Track::default()
    };
    let query = stream_info_query(&track, &options("soundcloud", false));
    assert_eq!(query["platform"], "soundcloud");
    assert_eq!(query["q"], "cherche");
  }

  #[test]
  fn a_track_keeps_its_own_platform_in_a_soundcloud_session() {
    let ytmusic = Track {
      id: Some("alb_1".into()),
      platform: Some("ytmusic".into()),
      ..Track::default()
    };
    let query = stream_info_query(&ytmusic, &options("soundcloud", false));
    assert_eq!(query["platform"], "ytmusic");
    let short_link = Track {
      id: Some("dQw4w9WgXcQ".into()),
      url: Some("https://youtu.be/dQw4w9WgXcQ".into()),
      platform: Some("youtube".into()),
      ..Track::default()
    };
    let query = stream_info_query(&short_link, &options("soundcloud", false));
    assert_eq!(query["platform"], "youtube");
    let sc = Track {
      id: Some("123456789".into()),
      url: Some("https://soundcloud.com/a/b".into()),
      platform: Some("soundcloud".into()),
      ..Track::default()
    };
    let query = stream_info_query(&sc, &options("ytmusic", false));
    assert_eq!(query["platform"], "soundcloud");
    assert_eq!(query["id"], "123456789");
    assert_eq!(query["url"], "https://soundcloud.com/a/b");
  }

  #[test]
  fn tracks_without_a_youtube_id_are_looked_up_first() {
    let titled = |id: &str| Track {
      id: Some(id.to_string()),
      title: Some("T".to_string()),
      ..Track::default()
    };
    assert!(needs_youtube_lookup(&titled("alb_123_0"), "ytmusic"));
    assert!(needs_youtube_lookup(&titled("cand_abc"), "ytmusic"));
    assert!(!needs_youtube_lookup(&titled("dQw4w9WgXcQ"), "ytmusic"));
    assert!(
      !needs_youtube_lookup(&titled("alb_123_0"), "soundcloud"),
      "session SoundCloud"
    );
    let on_soundcloud = Track {
      platform: Some("soundcloud".to_string()),
      ..titled("42")
    };
    assert!(!needs_youtube_lookup(&on_soundcloud, "ytmusic"));
    let by_url = Track {
      url: Some("https://www.youtube.com/watch?v=abc".to_string()),
      ..titled("x")
    };
    assert!(!needs_youtube_lookup(&by_url, "ytmusic"));
    assert!(!needs_youtube_lookup(
      &Track {
        title: None,
        ..titled("x")
      },
      "ytmusic"
    ));
  }

  #[test]
  fn a_local_url_rewrites_the_old_server_address() {
    assert_eq!(
      local_url("http://127.0.0.1:38472/api/x?a=1"),
      "riff://local/api/x?a=1"
    );
    assert_eq!(local_url("http://localhost:1/api/x"), "riff://local/api/x");
    assert_eq!(local_url("riff://local/api/x"), "riff://local/api/x");
    assert_eq!(local_url("https://exemple.org/a"), "https://exemple.org/a");
  }
}
