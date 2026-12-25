//! Local crash report, written by the panic hook. Nothing is ever sent.
//!
//! Everything the hook runs must neither panic (a panic inside a hook aborts the process) nor wait for a lock the
//! falling thread may hold: no `tracing`, no `paths::*`.

use riff_core::logging::{redact, redact_urls};
use riff_core::maintenance::hide_home;
use riff_core::persist;
use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, ThreadId};
use std::time::SystemTime;

const MARKER: &str = "crash-pending";
/// Marker content never read beyond this.
const MARKER_BYTES: u64 = 128;
const APP_LOG: &str = "riff-app.log";
const LOG_TAIL_BYTES: u64 = 64 * 1024;
const LOG_TAIL_LINES: usize = 60;
const MAX_MESSAGE: usize = 4_000;
const MAX_REPORT: usize = 256 * 1024;
const ERROR_LINE_CHARS: usize = 800;
/// Per launch: a panic loop must not push out the first report, the most useful one.
const REPORTS_PER_LAUNCH: usize = 3;
const LINES_PER_LAUNCH: usize = 20;
const KEPT_REPORTS: usize = 5;

const CANNOT_UNWIND: &str = "panic in a function that cannot unwind";
const IN_CLEANUP: &str = "panic in a destructor during cleanup";

static ARMED: AtomicBool = AtomicBool::new(false);
static PENDING: Mutex<Option<PathBuf>> = Mutex::new(None);

struct Facts<'a> {
  version: &'a str,
  date: &'a str,
  os: &'a str,
  thread: &'a str,
  location: &'a str,
  message: &'a str,
  backtrace: &'a str,
  log_lines: &'a [String],
  anchor: usize,
}

/// Masks secrets, URLs and the home folder.
fn mask(text: &str, home: Option<&Path>) -> String {
  let masked = redact(&redact_urls(text));
  match home {
    Some(home) => hide_home(&masked, home),
    None => masked,
  }
}

/// Text of a report. The backtrace comes last: it is what the size limit cuts first.
fn render(facts: &Facts, home: Option<&Path>) -> String {
  let message: String = mask(facts.message, home)
    .chars()
    .take(MAX_MESSAGE)
    .collect();
  let mut text = mask(
    &format!(
      "Riff crash report\nVersion: {}\nDate: {}\nSystem: {}\nThread: {}\nLocation: {}\nMessage: {message}\n\n\
       Last log lines:\n{}\n\nAnchor: riff_app::crash::install = {:#x}\nBacktrace:\n{}\n",
      facts.version,
      facts.date,
      facts.os,
      facts.thread,
      facts.location,
      facts.log_lines.join("\n"),
      facts.anchor,
      facts.backtrace,
    ),
    home,
  );
  text.truncate(text.floor_char_boundary(MAX_REPORT));
  text
}

struct Panic<'a> {
  id: ThreadId,
  thread: &'a str,
  main: bool,
  location: &'a str,
  message: &'a str,
}

/// Threads whose panic is caught by their owner: the application goes on.
fn is_caught(thread: &str) -> bool {
  thread.starts_with(riff_plugins::THREAD_PREFIX)
    || thread == riff_audio::DECODE_THREAD
    || thread == crate::system::YTM_PAGE_THREAD
}

/// Last non-empty lines of the log, read from its end.
fn log_tail(path: &Path) -> Vec<String> {
  let read = || -> io::Result<(u64, Vec<u8>)> {
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(LOG_TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(LOG_TAIL_BYTES).read_to_end(&mut bytes)?;
    Ok((start, bytes))
  };
  let Ok((start, bytes)) = read() else {
    return Vec::new();
  };
  let text = String::from_utf8_lossy(&bytes);
  let mut lines: Vec<String> = text
    .lines()
    // Cut at the start of the tail: it could hold half a secret, which masking would miss.
    .skip(usize::from(start > 0))
    .filter(|line| !line.is_empty())
    .map(str::to_string)
    .collect();
  lines.drain(..lines.len().saturating_sub(LOG_TAIL_LINES));
  lines
}

/// Sort key of a report name, `None` for any other file.
fn report_key(name: &str) -> Option<(&str, u32)> {
  let rest = name.strip_prefix("crash-")?.strip_suffix(".txt")?;
  let (stamp, suffix) = (rest.get(..19)?, rest.get(19..)?);
  let stamped = stamp.bytes().enumerate().all(|(index, byte)| match index {
    8 | 15 => byte == b'-',
    _ => byte.is_ascii_digit(),
  });
  let number = if suffix.is_empty() {
    0
  } else {
    let digits = suffix.strip_prefix('-')?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) || digits.len() > 3 {
      return None;
    }
    digits.parse().ok()?
  };
  stamped.then_some((stamp, number))
}

/// Report names in `dir`, oldest first.
fn report_names(dir: &Path) -> Vec<String> {
  let mut names: Vec<String> = fs::read_dir(dir)
    .into_iter()
    .flatten()
    .flatten()
    .filter_map(|entry| entry.file_name().into_string().ok())
    .filter(|name| report_key(name).is_some())
    .collect();
  names.sort_by(|a, b| report_key(a).cmp(&report_key(b)));
  names
}

/// Creates a new report file and returns its name. A report cut short is better than none: no temporary file.
fn write_report(dir: &Path, stamp: &str, text: &str) -> Option<String> {
  for n in 0..100 {
    let name = match n {
      0 => format!("crash-{stamp}.txt"),
      n => format!("crash-{stamp}-{n}.txt"),
    };
    match OpenOptions::new()
      .write(true)
      .create_new(true)
      .open(dir.join(&name))
    {
      Ok(mut file) => {
        let _ = file.write_all(text.as_bytes());
        return Some(name);
      }
      Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
      Err(_) => break,
    }
  }
  None
}

/// Removes the oldest reports, never the one just written (the clock may have been set back).
fn prune(dir: &Path, new: &str) {
  let names = report_names(dir);
  let excess = names.len().saturating_sub(KEPT_REPORTS);
  for name in names.iter().filter(|name| *name != new).take(excess) {
    let _ = fs::remove_file(dir.join(name));
  }
}

struct Recorder {
  dir: PathBuf,
  home: Option<PathBuf>,
  reports: AtomicUsize,
  lines: AtomicUsize,
  /// Reports written by each thread. Only ever `try_lock`ed.
  by_thread: Mutex<Vec<(ThreadId, String)>>,
  /// The first cause keeps the marker.
  marked: AtomicBool,
  armed: &'static AtomicBool,
}

impl Recorder {
  fn new(dir: PathBuf, home: Option<PathBuf>, armed: &'static AtomicBool) -> Self {
    Self {
      dir,
      home,
      reports: AtomicUsize::new(0),
      lines: AtomicUsize::new(0),
      by_thread: Mutex::new(Vec::new()),
      marked: AtomicBool::new(false),
      armed,
    }
  }

  /// Every I/O error is ignored.
  fn record(&self, panic: &Panic) {
    let now = jiff::Timestamp::try_from(SystemTime::now()).unwrap_or_default();
    // The process stops after these, whatever the thread.
    let fatal = panic.message == CANNOT_UNWIND || panic.message == IN_CLEANUP;
    let caught = !fatal && is_caught(panic.thread);
    // A report already written by the thread that stops the process holds the cause.
    let known = if fatal {
      self.by_thread.try_lock().ok().and_then(|written| {
        written
          .iter()
          .find(|(id, _)| *id == panic.id)
          .map(|(_, name)| name.clone())
      })
    } else {
      None
    };
    let report = known.is_none()
      && !caught
      && (self.reports.fetch_add(1, Ordering::Relaxed) < REPORTS_PER_LAUNCH || fatal);
    // Read before the `ERROR` line, which would repeat the report's own facts.
    let log = self.dir.join(APP_LOG);
    let log_lines = if report { log_tail(&log) } else { Vec::new() };
    self.log_error(&log, now, panic);
    let written = report
      .then(|| {
        let text = render(
          &Facts {
            version: env!("CARGO_PKG_VERSION"),
            date: &now.to_string(),
            os: &format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            thread: panic.thread,
            location: panic.location,
            message: panic.message,
            // Full form: it keeps the addresses, a published release having no symbols on Windows.
            backtrace: &format!("{:#}", Backtrace::force_capture()),
            log_lines: &log_lines,
            anchor: install as *const () as usize,
          },
          self.home.as_deref(),
        );
        let stamp = now.strftime("%Y%m%d-%H%M%S-%3f").to_string();
        let name = write_report(&self.dir, &stamp, &text)?;
        prune(&self.dir, &name);
        Some(name)
      })
      .flatten();
    if let Some(name) = &written
      && let Ok(mut by_thread) = self.by_thread.try_lock()
    {
      by_thread.push((panic.id, name.clone()));
    }
    // Only the main thread and an abort close the application.
    if (panic.main || fatal)
      && self.armed.load(Ordering::Relaxed)
      // Reports used up: the latest one is still worth offering.
      && let Some(name) = known.or(written).or_else(|| report_names(&self.dir).pop())
      && !self.marked.swap(true, Ordering::Relaxed)
    {
      let _ = persist::write_atomic(&self.dir.join(MARKER), name.as_bytes());
    }
  }

  fn log_error(&self, log: &Path, now: jiff::Timestamp, panic: &Panic) {
    if self.lines.fetch_add(1, Ordering::Relaxed) >= LINES_PER_LAUNCH {
      return;
    }
    let line = format!(
      "panic in thread '{}' at {}: {}",
      panic.thread, panic.location, panic.message
    )
    .replace(['\r', '\n'], " ");
    let line: String = mask(&line, self.home.as_deref())
      .chars()
      .take(ERROR_LINE_CHARS)
      .collect();
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log) {
      let _ = file.write_all(format!("{now:.6} ERROR riff_app::crash: {line}\n").as_bytes());
    }
  }
}

/// With MSVC, a panic in a destructor during cleanup ends in `terminate`, which calls no hook but raises `SIGABRT`
/// through `abort`.
#[cfg(windows)]
mod on_abort {
  use super::{AtomicBool, IN_CLEANUP, Ordering, Panic, Recorder, ThreadId, thread};
  use std::sync::{Arc, OnceLock};

  const SIGABRT: i32 = 22;

  unsafe extern "C" {
    fn signal(signal: i32, handler: extern "C" fn(i32)) -> usize;
  }

  /// The handler takes no context: the recorder of the first install, and the main thread.
  static RECORDER: OnceLock<(Arc<Recorder>, ThreadId)> = OnceLock::new();

  extern "C" fn record_abort(_: i32) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
      return;
    }
    if let Some((recorder, main)) = RECORDER.get() {
      let current = thread::current();
      recorder.record(&Panic {
        id: current.id(),
        thread: current.name().unwrap_or("<unnamed>"),
        main: current.id() == *main,
        location: "<unknown>",
        message: IN_CLEANUP,
      });
    }
  }

  pub(super) fn install(recorder: Arc<Recorder>, main: ThreadId) {
    if RECORDER.set((recorder, main)).is_ok() {
      // SAFETY: `signal` of the C runtime, with a handler of the expected ABI that lives as long as the process and
      // cannot unwind. The runtime calls it on the aborting thread, not from an asynchronous interrupt.
      unsafe { signal(SIGABRT, record_abort) };
    }
  }
}

/// Chains a panic hook writing the report in `dir`, the log folder. The calling thread is the main one.
pub fn install(dir: PathBuf) {
  let recorder = std::sync::Arc::new(Recorder::new(dir, dirs::home_dir(), &ARMED));
  let main = thread::current().id();
  #[cfg(windows)]
  on_abort::install(std::sync::Arc::clone(&recorder), main);
  let previous = panic::take_hook();
  panic::set_hook(Box::new(move |info| {
    let current = thread::current();
    let payload = info.payload();
    recorder.record(&Panic {
      id: current.id(),
      thread: current.name().unwrap_or("<unnamed>"),
      main: current.id() == main,
      location: &info.location().map(ToString::to_string).unwrap_or_default(),
      message: payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("<no message>"),
    });
    previous(info);
  }));
}

/// Confirms this is the main instance: from then on, a crash is told at the next launch.
pub fn arm() {
  ARMED.store(true, Ordering::Relaxed);
}

/// Report of the crash that closed the previous session, once. The marker is data: only the name of an existing
/// report of `dir` is accepted.
#[must_use]
pub fn take_pending(dir: &Path) -> Option<PathBuf> {
  let marker = dir.join(MARKER);
  let mut name = String::new();
  let read = File::open(&marker).and_then(|file| file.take(MARKER_BYTES).read_to_string(&mut name));
  let _ = fs::remove_file(&marker);
  read.ok()?;
  report_key(&name)?;
  let path = dir.join(&name);
  fs::symlink_metadata(&path)
    .is_ok_and(|meta| meta.is_file())
    .then_some(path)
}

/// Most recent report in `dir`.
#[must_use]
pub fn latest_report(dir: &Path) -> Option<PathBuf> {
  report_names(dir).pop().map(|name| dir.join(name))
}

/// Hands the report found at launch to the interface, which does not exist yet.
pub fn set_pending(report: PathBuf) {
  if let Ok(mut pending) = PENDING.lock() {
    *pending = Some(report);
  }
}

#[must_use]
pub fn claim_pending() -> Option<PathBuf> {
  PENDING.lock().ok()?.take()
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::test_temp::TempDir;
  use std::fs;

  const SECRET: &str = "SENTINEL123";

  fn home() -> PathBuf {
    PathBuf::from("/home/janedoe")
  }

  static ARMED_FOR_TESTS: AtomicBool = AtomicBool::new(true);

  fn recorder(dir: &Path) -> Recorder {
    Recorder::new(dir.to_path_buf(), None, &ARMED_FOR_TESTS)
  }

  fn panic_on(thread: &'static str, main: bool) -> Panic<'static> {
    Panic {
      id: thread::current().id(),
      thread,
      main,
      location: "src/x.rs:1:2",
      message: "boom",
    }
  }

  fn reports(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
      .unwrap()
      .map(|entry| entry.unwrap().file_name().into_string().unwrap())
      .filter(|name| report_key(name).is_some())
      .collect();
    names.sort_by_key(|name| report_key(name).map(|(stamp, n)| (stamp.to_string(), n)));
    names
  }

  #[test]
  fn the_report_holds_the_facts_and_no_secret_or_profile_name() {
    let leak = format!(
      "token={SECRET} Authorization: Bearer {SECRET}\nhttps://h.example/p?sig={SECRET} /home/janedoe/Music/a.mp3"
    );
    let lines = [format!("INFO {leak}"), "INFO last line".to_string()];
    let message = format!("index out of bounds {leak}");
    let text = render(
      &Facts {
        version: "9.8.7",
        date: "2026-12-23T10:00:00Z",
        os: "windows x86_64",
        thread: "main",
        location: "/home/janedoe/riff/src/x.rs:1:2",
        message: &message,
        backtrace: &format!("0: frame {leak}"),
        log_lines: &lines,
        anchor: 0xabc,
      },
      Some(&home()),
    );
    for wanted in [
      "9.8.7",
      "windows x86_64",
      "Thread: main",
      "src/x.rs:1:2",
      "index out of bounds",
      "INFO last line",
      "0: frame",
      "Anchor: riff_app::crash::install = 0xabc",
    ] {
      assert!(text.contains(wanted), "{wanted} missing: {text}");
    }
    assert!(!text.contains(SECRET), "{text}");
    assert!(!text.contains("janedoe"), "{text}");
  }

  #[test]
  fn a_huge_message_and_backtrace_are_bounded_on_a_character_boundary() {
    let message = "é".repeat(10_000);
    let lines = ["INFO kept".to_string()];
    let text = render(
      &Facts {
        version: "1",
        date: "d",
        os: "o",
        thread: "main",
        location: "l",
        message: &message,
        backtrace: &"ü".repeat(400_000),
        log_lines: &lines,
        anchor: 1,
      },
      None,
    );
    assert!(text.len() <= MAX_REPORT && text.len() > MAX_REPORT - 8);
    assert_eq!(text.matches('é').count(), MAX_MESSAGE);
    assert!(text.contains("INFO kept"));
  }

  #[test]
  fn an_unwritable_folder_is_ignored() {
    let dir = TempDir::new("crash-unwritable");
    let file = dir.join("logs");
    fs::write(&file, b"a file").unwrap();
    recorder(&file).record(&panic_on("main", true));
    assert_eq!(fs::read(&file).unwrap(), b"a file");
  }

  #[test]
  fn the_report_takes_the_last_log_lines_and_the_log_gets_one_error_line() {
    let dir = TempDir::new("crash-log");
    let mut log = vec![b'x'; 70_000];
    log.push(b'\n');
    for n in 0..100 {
      log.extend_from_slice(format!("INFO line {n}\n\n").as_bytes());
    }
    log.extend_from_slice(b"INFO bad \xff byte\n");
    fs::write(dir.join(APP_LOG), &log).unwrap();
    recorder(&dir).record(&Panic {
      message: "first\ntoken=abcdef",
      ..panic_on("worker", false)
    });
    let report = fs::read_to_string(dir.join(&reports(&dir)[0])).unwrap();
    assert!(report.contains("INFO line 41\n") && !report.contains("INFO line 40\n"));
    assert!(report.contains("INFO bad") && !report.contains("xxx"));
    let log = String::from_utf8_lossy(&fs::read(dir.join(APP_LOG)).unwrap()).into_owned();
    let last = log.lines().last().unwrap();
    assert!(
      last.contains(
        " ERROR riff_app::crash: panic in thread 'worker' at src/x.rs:1:2: first token=***"
      ),
      "{last}"
    );
  }

  #[test]
  fn only_five_reports_are_kept_and_other_files_stay() {
    let dir = TempDir::new("crash-rotation");
    let old: Vec<String> = (1..=5)
      .map(|day| format!("crash-2020010{day}-000000-000.txt"))
      .collect();
    let others = [
      "crash-notes.txt",
      "riff-app.log",
      "crash-20200101-000000-000.log",
    ];
    for name in old.iter().map(String::as_str).chain(others) {
      fs::write(dir.join(name), b"x").unwrap();
    }
    recorder(&dir).record(&panic_on("worker", false));
    let kept = reports(&dir);
    assert_eq!(kept.len(), 5);
    assert_eq!(kept[..4], old[1..]);
    for name in others {
      assert!(dir.join(name).exists(), "{name}");
    }
    assert_eq!(latest_report(&dir), Some(dir.join(&kept[4])));
  }

  #[test]
  fn a_clock_set_back_never_removes_the_new_report() {
    let dir = TempDir::new("crash-clock");
    for day in 1..=5 {
      fs::write(dir.join(format!("crash-2999010{day}-000000-000.txt")), b"x").unwrap();
    }
    recorder(&dir).record(&panic_on("main", true));
    let report = take_pending(&dir).expect("the new report is still there");
    assert!(fs::read_to_string(report).unwrap().contains("boom"));
    assert_eq!(reports(&dir).len(), 5);
  }

  #[test]
  fn a_panic_loop_keeps_the_first_report_and_bounds_the_log() {
    let dir = TempDir::new("crash-loop");
    let recorder = recorder(&dir);
    recorder.record(&Panic {
      message: "the first",
      ..panic_on("worker", false)
    });
    for _ in 0..50 {
      recorder.record(&panic_on("worker", false));
    }
    let kept = reports(&dir);
    assert_eq!(kept.len(), 3);
    assert!(
      fs::read_to_string(dir.join(&kept[0]))
        .unwrap()
        .contains("the first")
    );
    let log = fs::read_to_string(dir.join(APP_LOG)).unwrap();
    assert_eq!(log.lines().count(), 20);
    assert!(!dir.join(MARKER).exists());
    // The main thread falls once the reports are used up: the latest one is still offered.
    recorder.record(&panic_on("main", true));
    assert_eq!(take_pending(&dir), Some(dir.join(&kept[2])));
  }

  fn marked(dir: &Path) -> String {
    fs::read_to_string(take_pending(dir).expect("marker")).unwrap()
  }

  #[test]
  fn the_first_report_of_the_main_thread_keeps_the_marker() {
    let dir = TempDir::new("crash-first");
    let recorder = recorder(&dir);
    recorder.record(&Panic {
      message: "the cause",
      ..panic_on("main", true)
    });
    recorder.record(&Panic {
      message: "a later one",
      ..panic_on("main", true)
    });
    assert!(marked(&dir).contains("Message: the cause"));
  }

  #[test]
  fn a_panic_that_aborts_on_a_thread_with_a_report_marks_that_report() {
    let dir = TempDir::new("crash-abort-known");
    let recorder = recorder(&dir);
    recorder.record(&Panic {
      message: "the cause",
      ..panic_on("worker", false)
    });
    assert!(!dir.join(MARKER).exists());
    recorder.record(&Panic {
      message: CANNOT_UNWIND,
      ..panic_on("worker", false)
    });
    assert_eq!(reports(&dir).len(), 1);
    assert!(marked(&dir).contains("Message: the cause"));
  }

  #[test]
  fn a_panic_that_aborts_is_reported_whatever_the_thread_and_the_budget() {
    for message in [CANNOT_UNWIND, IN_CLEANUP] {
      let dir = TempDir::new("crash-abort-caught");
      let recorder = recorder(&dir);
      recorder.record(&panic_on("riff-audio-decode", false));
      assert!(reports(&dir).is_empty());
      recorder.record(&Panic {
        message,
        ..panic_on("riff-audio-decode", false)
      });
      assert!(marked(&dir).contains(&format!("Message: {message}")));
    }
  }

  #[test]
  fn an_instance_not_confirmed_as_the_main_one_reports_without_marker() {
    static NOT_ARMED: AtomicBool = AtomicBool::new(false);
    let dir = TempDir::new("crash-unarmed");
    Recorder::new(dir.to_path_buf(), None, &NOT_ARMED).record(&panic_on("main", true));
    assert_eq!(reports(&dir).len(), 1);
    assert!(!dir.join(MARKER).exists());
  }

  #[test]
  fn the_line_cut_at_the_start_of_the_tail_is_left_out() {
    let dir = TempDir::new("crash-cut");
    let mut log = vec![b'x'; 70_000];
    log.push(b'\n');
    for n in 0..10 {
      log.extend_from_slice(format!("INFO line {n}\n").as_bytes());
    }
    fs::write(dir.join(APP_LOG), &log).unwrap();
    let lines = log_tail(&dir.join(APP_LOG));
    assert_eq!(lines.len(), 10, "{:.80}", lines[0]);
    assert_eq!(lines[0], "INFO line 0");
  }

  #[test]
  fn caught_panics_only_leave_a_log_line() {
    let dir = TempDir::new("crash-caught");
    let recorder = recorder(&dir);
    for thread in ["plugin a.rhai", "riff-audio-decode", "riff-ytm-page"] {
      recorder.record(&panic_on(thread, false));
    }
    assert!(reports(&dir).is_empty());
    assert_eq!(
      fs::read_to_string(dir.join(APP_LOG))
        .unwrap()
        .lines()
        .count(),
      3
    );
  }

  #[test]
  fn the_pending_report_is_given_once() {
    let dir = TempDir::new("crash-pending");
    recorder(&dir).record(&panic_on("main", true));
    let name = reports(&dir).remove(0);
    assert_eq!(take_pending(&dir), Some(dir.join(name)));
    assert_eq!(take_pending(&dir), None);
  }

  #[test]
  fn a_hostile_marker_gives_nothing_and_is_removed() {
    let dir = TempDir::new("crash-hostile");
    let logs = dir.join("logs");
    fs::create_dir(&logs).unwrap();
    let valid = "crash-20260101-000000-000.txt";
    fs::write(dir.join(valid), b"outside").unwrap();
    fs::write(logs.join("evil.exe"), b"x").unwrap();
    fs::create_dir(logs.join("crash-20260101-000000-001.txt")).unwrap();
    for content in [
      format!("../{valid}"),
      dir.join(valid).display().to_string(),
      "evil.exe".to_string(),
      "a".repeat(100_000),
      // Right format, no such file in the folder, or not a file.
      valid.to_string(),
      "crash-20260101-000000-001.txt".to_string(),
      String::new(),
    ] {
      fs::write(logs.join(MARKER), &content).unwrap();
      assert_eq!(take_pending(&logs), None, "{content:.60}");
      assert!(!logs.join(MARKER).exists());
    }
  }

  #[test]
  fn the_crash_marker_is_replaced_whole() {
    let dir = TempDir::new("crash-marker");
    fs::write(dir.join(MARKER), "old").unwrap();
    fs::hard_link(dir.join(MARKER), dir.join("kept")).unwrap();
    recorder(&dir).record(&panic_on("main", true));
    assert_eq!(fs::read_to_string(dir.join("kept")).unwrap(), "old");
    assert_eq!(
      fs::read_to_string(dir.join(MARKER)).unwrap(),
      reports(&dir)[0]
    );
  }
}
