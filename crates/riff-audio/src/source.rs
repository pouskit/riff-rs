//! Audio sources: file, memory, HTTP by ranges via a `RangeFetcher` supplied by the caller.

use std::any::Any;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSource;

use crate::AudioError;

/// Reading by byte ranges, implemented by the caller (`riff_core::net`).
/// `Any`: the caller recognizes its own fetcher behind a [`Source`].
pub trait RangeFetcher: Any + Send + Sync {
  /// Opens a stream from `start`, up to `end` exclusive if given.
  ///
  /// # Errors
  /// Network error or range rejected.
  fn fetch(&self, start: u64, end: Option<u64>) -> io::Result<Box<dyn Read + Send>>;

  /// Total size, if known.
  fn len(&self) -> Option<u64>;

  fn is_empty(&self) -> bool {
    self.len() == Some(0)
  }
}

/// Fetching the segments of a split track (HLS), implemented by the caller.
pub trait SegmentFetcher: Send + Sync {
  /// Opens the stream of segment `index`.
  ///
  /// # Errors
  /// Network error or segment rejected.
  fn fetch(&self, index: usize) -> io::Result<Box<dyn Read + Send>>;
}

/// Track in fMP4 segments: an initialization header then segments of known duration.
#[derive(Clone)]
pub struct Segmented {
  pub init: Arc<[u8]>,
  /// Start of each segment (cumulative announced durations), `starts[0]` = 0.
  pub starts: Arc<[Duration]>,
  /// Total duration: sum of the announced durations.
  pub duration: Duration,
  pub fetcher: Arc<dyn SegmentFetcher>,
}

impl Segmented {
  /// Segment containing the instant `at`.
  pub(crate) fn segment_at(&self, at: Duration) -> usize {
    self
      .starts
      .partition_point(|start| *start <= at)
      .saturating_sub(1)
  }
}

/// Origin of a track's data.
#[derive(Clone)]
pub enum Source {
  File(PathBuf),
  Memory(Arc<[u8]>),
  Http(Arc<dyn RangeFetcher>),
  Segmented(Segmented),
}

impl From<Vec<u8>> for Source {
  fn from(bytes: Vec<u8>) -> Self {
    Self::Memory(bytes.into())
  }
}

impl std::fmt::Debug for Source {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::File(path) => f.debug_tuple("File").field(path).finish(),
      Self::Memory(bytes) => write!(f, "Memory({} bytes)", bytes.len()),
      Self::Http(_) => f.write_str("Http"),
      Self::Segmented(segmented) => write!(f, "Segmented({} segments)", segmented.starts.len()),
    }
  }
}

/// Bytes kept behind the read position: covers the interleaving of two tracks
/// of an mp4 (areas about ten KB apart).
const WINDOW_KEEP: usize = 1 << 20;
/// Size above which the window is trimmed back to `WINDOW_KEEP` (amortized copy).
const WINDOW_TRIM_AT: usize = 2 * WINDOW_KEEP;
/// Forward jump read and kept rather than reopening a connection: at a few Mbit/s,
/// 256 KiB are read in less than an HTTPS request opening followed by its ramp-up.
const SKIP_AHEAD_MAX: u64 = 256 << 10;
const SKIP_CHUNK: usize = 64 << 10;

/// HTTP stream: one connection opened from `stream_pos`, and a window of the last
/// bytes received. Only a backward jump outside the window or a large forward jump reopens a request.
struct RangeSource {
  fetcher: Arc<dyn RangeFetcher>,
  /// Logical read position.
  position: u64,
  stream: Mutex<Option<Box<dyn Read + Send>>>,
  /// Position of the next byte to come out of `stream`.
  stream_pos: u64,
  /// Last bytes received: `window[0]` is at offset `window_start`, the end at `stream_pos`.
  window: Vec<u8>,
  window_start: u64,
}

impl RangeSource {
  fn new(fetcher: Arc<dyn RangeFetcher>) -> Self {
    Self {
      fetcher,
      position: 0,
      stream: Mutex::new(None),
      stream_pos: 0,
      window: Vec::new(),
      window_start: 0,
    }
  }

  fn push_window(&mut self, bytes: &[u8]) {
    self.window.extend_from_slice(bytes);
    self.stream_pos += bytes.len() as u64;
    if self.window.len() > WINDOW_TRIM_AT {
      let cut = self.window.len() - WINDOW_KEEP;
      self.window.drain(..cut);
      self.window_start += cut as u64;
    }
  }

  fn slot(&mut self) -> io::Result<&mut Option<Box<dyn Read + Send>>> {
    self
      .stream
      .get_mut()
      .map_err(|_| io::Error::other("poisoned lock"))
  }

  /// Reads at most `buffer.len()` bytes from the open connection; 0 if none.
  fn read_stream(&mut self, len: usize, buffer: &mut [u8]) -> io::Result<usize> {
    match self.slot()?.as_mut() {
      Some(stream) => stream.read(&mut buffer[..len]),
      None => Ok(0),
    }
  }

  /// Restarts from a new connection at `position`.
  fn reopen(&mut self) -> io::Result<()> {
    *self.slot()? = None;
    self.window.clear();
    self.window_start = self.position;
    self.stream_pos = self.position;
    let stream = self.fetcher.fetch(self.position, None)?;
    *self.slot()? = Some(stream);
    Ok(())
  }
}

impl Read for RangeSource {
  fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
    if buffer.is_empty() {
      return Ok(0);
    }
    if self.position >= self.window_start && self.position < self.stream_pos {
      let from = (self.position - self.window_start) as usize;
      let count = buffer.len().min(self.window.len() - from);
      buffer[..count].copy_from_slice(&self.window[from..from + count]);
      self.position += count as u64;
      return Ok(count);
    }
    let open = self.slot()?.is_some();
    let reusable =
      open && self.position >= self.stream_pos && self.position - self.stream_pos <= SKIP_AHEAD_MAX;
    if !reusable {
      self.reopen()?;
    }
    let mut skip = Vec::new();
    while self.position > self.stream_pos {
      skip.resize(SKIP_CHUNK, 0);
      let want = skip.len().min((self.position - self.stream_pos) as usize);
      let count = self.read_stream(want, &mut skip)?;
      if count == 0 {
        return Ok(0);
      }
      self.push_window(&skip[..count]);
    }
    let count = self.read_stream(buffer.len(), buffer)?;
    self.push_window(&buffer[..count]);
    self.position += count as u64;
    Ok(count)
  }
}

impl Seek for RangeSource {
  fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid position");
    self.position = match target {
      SeekFrom::Start(offset) => offset,
      SeekFrom::Current(delta) => self
        .position
        .checked_add_signed(delta)
        .ok_or_else(invalid)?,
      SeekFrom::End(delta) => {
        let len = self
          .fetcher
          .len()
          .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "unknown size"))?;
        len.checked_add_signed(delta).ok_or_else(invalid)?
      }
    };
    Ok(self.position)
  }
}

impl MediaSource for RangeSource {
  fn is_seekable(&self) -> bool {
    self.fetcher.len().is_some()
  }

  fn byte_len(&self) -> Option<u64> {
    self.fetcher.len()
  }
}

/// Maximum size of a prefetched segment: beyond it, the server is not sending an audio segment.
const SEGMENT_MAX: u64 = 8 << 20;

/// Continuous reading of the header then the segments from `next`. The next segment is
/// downloaded ahead by a thread: the output buffer is too short to wait for the
/// server's first response at each segment. At most two segments in memory.
/// Errors are never `UnexpectedEof`, which `symphonia` would take for an end of stream.
pub(crate) struct SegmentReader {
  segmented: Segmented,
  /// Behind a lock so the reader is `Sync` (required by `MediaSource`).
  current: Mutex<Option<Box<dyn Read + Send>>>,
  next: usize,
  prefetch: Option<(usize, JoinHandle<io::Result<Vec<u8>>>)>,
  /// Raised on `Drop`: the prefetch in progress stops downloading.
  cancel: Arc<AtomicBool>,
  position: u64,
}

impl Drop for SegmentReader {
  fn drop(&mut self) {
    self.cancel.store(true, Ordering::Relaxed);
  }
}

impl SegmentReader {
  pub(crate) fn new(segmented: Segmented, first: usize) -> Self {
    let init = Cursor::new(segmented.init.clone());
    Self {
      segmented,
      current: Mutex::new(Some(Box::new(init))),
      next: first,
      prefetch: None,
      cancel: Arc::new(AtomicBool::new(false)),
      position: 0,
    }
  }

  fn start_prefetch(&mut self, index: usize) {
    if index >= self.segmented.starts.len() {
      return;
    }
    let fetcher = self.segmented.fetcher.clone();
    let cancel = Arc::clone(&self.cancel);
    let handle = std::thread::Builder::new()
      .name("riff-segment".into())
      .spawn(move || {
        let mut stream = fetcher.fetch(index)?.take(SEGMENT_MAX + 1);
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 64 << 10];
        loop {
          if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("prefetch cancelled"));
          }
          let count = match stream.read(&mut chunk) {
            Ok(count) => count,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
          };
          if count == 0 {
            break;
          }
          bytes.extend_from_slice(&chunk[..count]);
        }
        if bytes.len() as u64 > SEGMENT_MAX {
          return Err(io::Error::other("segment too large"));
        }
        Ok(bytes)
      });
    // Without a thread, the segment will simply be read on demand.
    self.prefetch = handle.ok().map(|handle| (index, handle));
  }

  fn current(&mut self) -> io::Result<&mut Option<Box<dyn Read + Send>>> {
    self
      .current
      .get_mut()
      .map_err(|_| io::Error::other("poisoned lock"))
  }

  /// Moves to the next segment; `false` after the last.
  fn advance(&mut self) -> io::Result<bool> {
    let index = self.next;
    if index >= self.segmented.starts.len() {
      *self.current()? = None;
      return Ok(false);
    }
    let stream: Box<dyn Read + Send> = match self.prefetch.take() {
      Some((at, handle)) if at == index => {
        let bytes = handle
          .join()
          .map_err(|_| io::Error::other("prefetch interrupted"))??;
        Box::new(Cursor::new(bytes))
      }
      _ => self.segmented.fetcher.fetch(index)?,
    };
    *self.current()? = Some(stream);
    self.next = index + 1;
    self.start_prefetch(index + 1);
    Ok(true)
  }
}

impl Read for SegmentReader {
  fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
    if buffer.is_empty() {
      return Ok(0);
    }
    loop {
      let Some(current) = self.current()?.as_mut() else {
        return Ok(0);
      };
      let count = current.read(buffer)?;
      if count > 0 {
        self.position += count as u64;
        return Ok(count);
      }
      if !self.advance()? {
        return Ok(0);
      }
    }
  }
}

impl Seek for SegmentReader {
  fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
    match target {
      SeekFrom::Current(0) => Ok(self.position),
      SeekFrom::Start(offset) if offset == self.position => Ok(self.position),
      _ => Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "seek not possible in a segmented stream",
      )),
    }
  }
}

impl MediaSource for SegmentReader {
  fn is_seekable(&self) -> bool {
    false
  }

  fn byte_len(&self) -> Option<u64> {
    None
  }
}

/// Opens the source for `symphonia`, with the file extension as a hint.
pub(crate) fn open(source: &Source) -> Result<(Box<dyn MediaSource>, Hint), AudioError> {
  let mut hint = Hint::new();
  let media: Box<dyn MediaSource> = match source {
    Source::File(path) => {
      if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
      }
      let file =
        File::open(path).map_err(|err| AudioError::Source(format!("{}: {err}", path.display())))?;
      Box::new(file)
    }
    Source::Memory(bytes) => Box::new(Cursor::new(bytes.clone())),
    Source::Http(fetcher) => Box::new(RangeSource::new(fetcher.clone())),
    // Probe of the header alone, in memory: no request before the first read.
    Source::Segmented(segmented) => {
      hint.with_extension("mp4");
      Box::new(Cursor::new(segmented.init.clone()))
    }
  };
  Ok((media, hint))
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::PoisonError;
  use std::sync::atomic::{AtomicUsize, Ordering};

  struct CountingFetcher {
    bytes: Vec<u8>,
    calls: AtomicUsize,
  }

  impl CountingFetcher {
    fn new(len: usize) -> Arc<Self> {
      // Pseudo-random sequence: a byte offset would show.
      let mut state = 0x2545_F491u32;
      let bytes = (0..len)
        .map(|_| {
          state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
          (state >> 24) as u8
        })
        .collect();
      Arc::new(Self {
        bytes,
        calls: AtomicUsize::new(0),
      })
    }

    fn slice(&self, offset: u64, len: usize) -> &[u8] {
      let start = offset as usize;
      &self.bytes[start..start + len]
    }

    fn calls(&self) -> usize {
      self.calls.load(Ordering::Relaxed)
    }
  }

  impl RangeFetcher for CountingFetcher {
    fn fetch(&self, start: u64, end: Option<u64>) -> io::Result<Box<dyn Read + Send>> {
      self.calls.fetch_add(1, Ordering::Relaxed);
      let end = end.map_or(self.bytes.len(), |e| e as usize);
      Ok(Box::new(Cursor::new(
        self.bytes[start as usize..end].to_vec(),
      )))
    }

    fn len(&self) -> Option<u64> {
      Some(self.bytes.len() as u64)
    }
  }

  fn read_at(source: &mut RangeSource, offset: u64, len: usize) -> Vec<u8> {
    source.seek(SeekFrom::Start(offset)).expect("seek");
    let mut out = vec![0u8; len];
    source.read_exact(&mut out).expect("read");
    out
  }

  #[test]
  fn two_close_cursors_share_one_connection() {
    let fetcher = CountingFetcher::new(3 << 20);
    let mut source = RangeSource::new(fetcher.clone());
    let (mut a, mut b) = (100_000u64, 112_000u64);
    for _ in 0..2000 {
      let got = read_at(&mut source, a, 20);
      assert_eq!(got, fetcher.slice(a, 20));
      a += 20;
      let got = read_at(&mut source, b, 600);
      assert_eq!(got, fetcher.slice(b, 600));
      b += 600;
    }
    assert_eq!(fetcher.calls(), 1);
  }

  #[test]
  fn forward_jump_below_threshold_keeps_the_connection() {
    let fetcher = CountingFetcher::new(2 << 20);
    let mut source = RangeSource::new(fetcher.clone());
    read_at(&mut source, 1000, 100);
    let near = 1100 + SKIP_AHEAD_MAX;
    assert_eq!(read_at(&mut source, near, 50), fetcher.slice(near, 50));
    assert_eq!(fetcher.calls(), 1);
    let far = near + 50 + SKIP_AHEAD_MAX + 1;
    assert_eq!(read_at(&mut source, far, 50), fetcher.slice(far, 50));
    assert_eq!(fetcher.calls(), 2);
  }

  #[test]
  fn backward_inside_window_is_free_and_outside_reopens() {
    let fetcher = CountingFetcher::new(6 << 20);
    let mut source = RangeSource::new(fetcher.clone());
    let mut out = vec![0u8; 5 << 20];
    source.read_exact(&mut out).expect("read");
    assert_eq!(out, fetcher.bytes[..5 << 20]);
    assert_eq!(fetcher.calls(), 1);
    assert!(source.window.len() <= WINDOW_TRIM_AT, "window not bounded");
    let inside = (5u64 << 20) - 1000;
    assert_eq!(
      read_at(&mut source, inside, 500),
      fetcher.slice(inside, 500)
    );
    assert_eq!(fetcher.calls(), 1);
    assert_eq!(read_at(&mut source, 10, 500), fetcher.bytes[10..510]);
    assert_eq!(fetcher.calls(), 2);
  }

  #[test]
  fn seek_variants_and_end_of_file() {
    let fetcher = CountingFetcher::new(10_000);
    let mut source = RangeSource::new(fetcher.clone());
    assert!(source.is_seekable());
    assert_eq!(source.byte_len(), Some(10_000));
    assert_eq!(source.seek(SeekFrom::End(-10)).expect("end"), 9990);
    let mut rest = Vec::new();
    source.read_to_end(&mut rest).expect("read");
    assert_eq!(rest, fetcher.bytes[9990..]);
    assert_eq!(source.seek(SeekFrom::Current(-20)).expect("relative"), 9980);
    assert!(source.seek(SeekFrom::Current(-20_000)).is_err());
    assert_eq!(read_at(&mut source, 9980, 20), fetcher.bytes[9980..]);
    // The end of the file opened a connection at 9990; 9980 is outside the window: a second one.
    assert_eq!(fetcher.calls(), 2);
  }

  struct FailingFetcher {
    calls: AtomicUsize,
  }

  struct FailAfter(usize);

  impl Read for FailAfter {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
      if self.0 == 0 {
        return Err(io::Error::other("connection dropped"));
      }
      let count = buffer.len().min(self.0);
      buffer[..count].fill(7);
      self.0 -= count;
      Ok(count)
    }
  }

  impl RangeFetcher for FailingFetcher {
    fn fetch(&self, _: u64, _: Option<u64>) -> io::Result<Box<dyn Read + Send>> {
      self.calls.fetch_add(1, Ordering::Relaxed);
      Ok(Box::new(FailAfter(100)))
    }

    fn len(&self) -> Option<u64> {
      Some(1000)
    }
  }

  #[test]
  fn read_error_is_reported_without_reopening() {
    let fetcher = Arc::new(FailingFetcher {
      calls: AtomicUsize::new(0),
    });
    let mut source = RangeSource::new(fetcher.clone());
    let mut buffer = [0u8; 64];
    assert_eq!(source.read(&mut buffer).expect("start"), 64);
    assert_eq!(source.read(&mut buffer).expect("end of the rest"), 36);
    assert!(source.read(&mut buffer).is_err());
    assert!(source.read(&mut buffer).is_err());
    assert_eq!(fetcher.calls.load(Ordering::Relaxed), 1);
  }

  /// Fake segments: segment `i` contains `i + 1` repeated 1000 times. Logs the requests.
  struct FakeSegments {
    calls: Mutex<Vec<usize>>,
    fail_at: Option<usize>,
  }

  impl SegmentFetcher for FakeSegments {
    fn fetch(&self, index: usize) -> io::Result<Box<dyn Read + Send>> {
      self
        .calls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(index);
      if self.fail_at == Some(index) {
        return Err(io::Error::other("segment unavailable"));
      }
      Ok(Box::new(Cursor::new(vec![index as u8 + 1; 1000])))
    }
  }

  fn segmented(count: usize, fail_at: Option<usize>) -> (Segmented, Arc<FakeSegments>) {
    let fetcher = Arc::new(FakeSegments {
      calls: Mutex::new(Vec::new()),
      fail_at,
    });
    let starts: Vec<Duration> = (0..count as u64).map(Duration::from_secs).collect();
    let segmented = Segmented {
      init: Arc::from(&b"INIT"[..]),
      starts: starts.into(),
      duration: Duration::from_secs(count as u64),
      fetcher: fetcher.clone(),
    };
    (segmented, fetcher)
  }

  fn calls(fetcher: &FakeSegments) -> Vec<usize> {
    let mut calls = fetcher.calls.lock().expect("lock").clone();
    calls.sort_unstable();
    calls
  }

  #[test]
  fn segments_are_read_after_the_init_in_order_without_early_requests() {
    let (segmented, fetcher) = segmented(3, None);
    let mut reader = SegmentReader::new(segmented, 1);
    assert!(calls(&fetcher).is_empty(), "request before read");
    let mut out = Vec::new();
    reader.read_to_end(&mut out).expect("read");
    assert_eq!(&out[..4], b"INIT");
    assert!(out[4..1004].iter().all(|b| *b == 2));
    assert!(out[1004..].iter().all(|b| *b == 3));
    assert_eq!(out.len(), 2004);
    assert_eq!(calls(&fetcher), vec![1, 2], "each segment only once");
  }

  #[test]
  fn segment_at_finds_the_segment_containing_the_instant() {
    let (segmented, _) = segmented(4, None);
    assert_eq!(segmented.segment_at(Duration::ZERO), 0);
    assert_eq!(segmented.segment_at(Duration::from_millis(999)), 0);
    assert_eq!(segmented.segment_at(Duration::from_secs(1)), 1);
    assert_eq!(segmented.segment_at(Duration::from_secs(99)), 3);
  }

  #[test]
  fn segment_failure_is_an_other_error_never_an_end_of_file() {
    let (segmented, _) = segmented(3, Some(1));
    let mut reader = SegmentReader::new(segmented, 0);
    let mut out = Vec::new();
    let err = reader.read_to_end(&mut out).expect_err("expected failure");
    assert_eq!(err.kind(), io::ErrorKind::Other);
  }

  #[test]
  fn segment_reader_is_not_seekable_beyond_its_position() {
    let (segmented, _) = segmented(2, None);
    let mut reader = SegmentReader::new(segmented, 0);
    assert!(!reader.is_seekable());
    assert_eq!(reader.byte_len(), None);
    let mut head = [0u8; 4];
    reader.read_exact(&mut head).expect("read");
    assert_eq!(reader.stream_position().expect("position"), 4);
    assert_eq!(reader.seek(SeekFrom::Start(4)).expect("position"), 4);
    let err = reader.seek(SeekFrom::Start(0)).expect_err("backward seek");
    assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    assert!(reader.seek(SeekFrom::End(0)).is_err());
  }
}
