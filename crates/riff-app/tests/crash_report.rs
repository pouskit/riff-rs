//! The real panic hook. Alone in its binary: the hook and the subscriber are global to the process.

use riff_app::crash;
use riff_core::logging::RotatingLog;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

#[path = "support/temp.rs"]
mod test_temp;

const TIMEOUT: Duration = Duration::from_secs(20);

/// Holds the log mutex for as long as the test wants.
struct Stalled {
  log: RotatingLog,
  entered: mpsc::Sender<()>,
  release: mpsc::Receiver<()>,
}

impl Write for Stalled {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    let _ = self.entered.send(());
    let _ = self.release.recv_timeout(TIMEOUT * 2);
    self.log.write(bytes)
  }

  fn flush(&mut self) -> io::Result<()> {
    self.log.flush()
  }
}

/// Panics in a thread of that name; fails if the hook blocks it.
fn crash_thread(name: &str) {
  let (done, ended) = mpsc::channel::<()>();
  let thread = thread::Builder::new()
    .name(name.to_string())
    .spawn(move || {
      let _done = done;
      panic!("boom in a test thread");
    })
    .unwrap();
  assert_eq!(
    ended.recv_timeout(TIMEOUT),
    Err(mpsc::RecvTimeoutError::Disconnected),
    "the hook blocked"
  );
  assert!(thread.join().is_err());
}

fn reports(dir: &Path) -> Vec<String> {
  let mut names: Vec<String> = fs::read_dir(dir)
    .unwrap()
    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
    .filter(|name| name.starts_with("crash-") && name.ends_with(".txt"))
    .collect();
  names.sort();
  names
}

#[test]
fn the_installed_hook_reports_panics() {
  let dir = test_temp::TempDir::new("crash-hook");
  let log_path = dir.join("riff-app.log");
  let (entered, stalled) = mpsc::channel();
  let (release, gate) = mpsc::channel();
  let writer = Stalled {
    log: RotatingLog::open(&log_path).unwrap(),
    entered,
    release: gate,
  };
  tracing_subscriber::fmt()
    .with_writer(Mutex::new(writer))
    .init();
  crash::install(dir.to_path_buf());
  crash::arm();

  crash_thread("riff-worker");
  let first = reports(&dir);
  assert_eq!(first.len(), 1);
  let text = fs::read_to_string(dir.join(&first[0])).unwrap();
  assert!(text.contains("Thread: riff-worker"), "{text}");
  assert!(text.contains("boom in a test thread") && text.contains("crash_report.rs"));
  let log = fs::read_to_string(&log_path).unwrap();
  assert!(
    log.contains(" ERROR riff_app::crash: panic in thread 'riff-worker'"),
    "{log}"
  );

  crash_thread("plugin x");
  assert_eq!(reports(&dir).len(), 1);
  assert_eq!(
    crash::take_pending(&dir),
    None,
    "no marker off the main thread"
  );

  // Another thread holds the log mutex, inside a write.
  let holder = thread::spawn(|| tracing::info!("stalled"));
  stalled.recv_timeout(TIMEOUT).unwrap();
  crash_thread("riff-second");
  assert_eq!(reports(&dir).len(), 2);
  release.send(()).unwrap();
  holder.join().unwrap();

  // The installing thread stands for the main one.
  assert!(std::panic::catch_unwind(|| panic!("main fell")).is_err());
  let report = crash::take_pending(&dir).expect("marker written");
  assert!(fs::read_to_string(report).unwrap().contains("main fell"));

  // A file where the folder should be: no second panic (it would abort), the process goes on.
  drop(std::panic::take_hook());
  let blocked = dir.join("not-a-folder");
  fs::write(&blocked, b"x").unwrap();
  crash::install(blocked.clone());
  crash_thread("riff-worker");
  assert_eq!(fs::read(&blocked).unwrap(), b"x");
  drop(std::panic::take_hook());
}

const CHILD: &str = "RIFF_CRASH_CHILD";

struct PanicsOnDrop;

impl Drop for PanicsOnDrop {
  fn drop(&mut self) {
    panic!("while cleaning up");
  }
}

extern "C" fn cannot_unwind() {
  panic!("the cause in a callback");
}

/// Run by the test below in its own process: it aborts. Does nothing otherwise.
#[test]
fn child_that_aborts() {
  let Ok(job) = std::env::var(CHILD) else {
    return;
  };
  let (kind, dir) = job.split_once('=').unwrap();
  crash::install(dir.into());
  crash::arm();
  let (thread, kind) = kind.split_once(':').unwrap();
  let kind = kind.to_string();
  let _ = thread::Builder::new()
    .name(thread.to_string())
    .spawn(move || {
      std::panic::catch_unwind(move || {
        if kind == "cleanup" {
          let _guard = PanicsOnDrop;
          panic!("the cause before cleanup");
        }
        cannot_unwind();
      })
    })
    .unwrap()
    .join();
}

#[test]
fn a_panic_that_aborts_marks_the_report_of_its_cause() {
  // Thread, way of aborting, what the marked report holds.
  for (thread, kind, told) in [
    ("riff-worker", "cleanup", "the cause before cleanup"),
    ("riff-worker", "callback", "the cause in a callback"),
    (
      "riff-audio-decode",
      "cleanup",
      "panic in a destructor during cleanup",
    ),
    (
      "riff-audio-decode",
      "callback",
      "panic in a function that cannot unwind",
    ),
  ] {
    let dir = test_temp::TempDir::new("crash-abort");
    let out = std::process::Command::new(std::env::current_exe().unwrap())
      .args(["--exact", "child_that_aborts", "--nocapture"])
      .env(CHILD, format!("{thread}:{kind}={}", dir.display()))
      .output()
      .unwrap();
    assert!(!out.status.success(), "{thread} {kind}");
    let report = crash::take_pending(&dir).unwrap_or_else(|| panic!("{thread} {kind}: no marker"));
    let text = fs::read_to_string(report).unwrap();
    assert!(
      text.contains(&format!("Message: {told}")),
      "{thread} {kind}: {text}"
    );
  }
}
