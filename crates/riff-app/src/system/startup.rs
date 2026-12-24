//! Startup: single instance, second instance, local channel shared with the rest of the application.

use super::SystemEvent;
use super::channel::{self, Claim, Server};
use super::host::Report;
use super::protocol::LyricsState;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc;

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static SERVER: OnceLock<Server> = OnceLock::new();
static SENDER: OnceLock<mpsc::UnboundedSender<SystemEvent>> = OnceLock::new();
static REPORT: OnceLock<Arc<Report>> = OnceLock::new();
static RECEIVER: Mutex<Option<mpsc::UnboundedReceiver<SystemEvent>>> = Mutex::new(None);

/// Continuation of the startup.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
  /// Launch the application.
  Run,
  /// Exit with this code: another instance's window was shown, or the test failed.
  Exit(i32),
}

/// Runtime of the local channel and system tasks: a single thread, the activity is low.
pub fn runtime() -> &'static tokio::runtime::Runtime {
  RUNTIME.get_or_init(|| {
    tokio::runtime::Builder::new_multi_thread()
      .worker_threads(1)
      .thread_name("riff-system")
      .enable_all()
      .build()
      .expect("local channel runtime")
  })
}

/// Sender of system events, once [`acquire`] is called.
pub fn sender() -> Option<mpsc::UnboundedSender<SystemEvent>> {
  SENDER.get().cloned()
}

/// Receiver of system events, handed over only once to the `iced` subscription.
pub fn take_events() -> Option<mpsc::UnboundedReceiver<SystemEvent>> {
  RECEIVER.lock().ok()?.take()
}

/// System thread state, readable by the settings page.
pub fn report() -> Option<Arc<Report>> {
  REPORT.get().cloned()
}

/// Records the system thread state (once only).
pub fn set_report(report: Arc<Report>) {
  let _ = REPORT.set(report);
}

/// This instance serves the local channel.
#[must_use]
pub fn serving() -> bool {
  SERVER.get().is_some()
}

/// Publishes the lyrics state to `riff lyrics` clients. No effect if this instance does not serve the channel.
pub fn publish_lyrics(state: LyricsState) {
  if let Some(server) = SERVER.get() {
    server.publish(state);
  }
}

/// Arguments that designate files: anything not starting with a dash, as absolute paths.
/// The second instance starts from another working folder, hence the absolute path.
#[must_use]
pub fn files_from_args(args: &[String], cwd: &Path) -> Vec<PathBuf> {
  args
    .iter()
    .filter(|arg| !arg.starts_with('-') && !arg.is_empty())
    .map(|arg| {
      let path = Path::new(arg);
      if path.is_absolute() {
        path.to_path_buf()
      } else {
        cwd.join(path)
      }
    })
    .collect()
}

/// Takes the local channel. Second instance: asks the first to show itself, then returns [`Outcome::Exit`].
pub fn acquire(args: &[String]) -> Outcome {
  let label = channel::channel_name();
  let (shows, mut show_events) = mpsc::unbounded_channel();
  let claim = runtime().block_on(channel::claim(&label, shows));
  match claim {
    Ok(Claim::Primary(server)) => {
      let (tx, rx) = mpsc::unbounded_channel();
      let forward = tx.clone();
      runtime().spawn(async move {
        while let Some(paths) = show_events.recv().await {
          if forward.send(SystemEvent::Show(paths)).is_err() {
            break;
          }
        }
      });
      let _ = SENDER.set(tx);
      if let Ok(mut slot) = RECEIVER.lock() {
        *slot = Some(rx);
      }
      let _ = SERVER.set(server);
      Outcome::Run
    }
    // Session launch while an instance is already running: nothing to show, the window must not pop up.
    Ok(Claim::Existing) if super::autostart::is_tray_launch(args) => Outcome::Exit(0),
    Ok(Claim::Existing) => {
      let cwd = std::env::current_dir().unwrap_or_default();
      let files = files_from_args(args, &cwd)
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
      match runtime().block_on(channel::notify_show(&label, files)) {
        Ok(()) => Outcome::Exit(0),
        Err(error) => {
          tracing::error!(%error, "another Riff instance answers badly on the local channel");
          Outcome::Exit(1)
        }
      }
    }
    Err(error) => {
      // No channel: the application starts anyway, without single instance or `riff lyrics`.
      tracing::warn!(%error, "local channel unavailable");
      Outcome::Run
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn flags_are_not_files_and_relative_paths_become_absolute() {
    let cwd = Path::new(if cfg!(windows) { r"C:\music" } else { "/music" });
    let args = [
      "--dev".to_string(),
      "a.mp3".to_string(),
      String::new(),
      "-x".to_string(),
    ];
    assert_eq!(files_from_args(&args, cwd), vec![cwd.join("a.mp3")]);
  }

  #[test]
  fn absolute_paths_are_kept() {
    let absolute = if cfg!(windows) {
      r"D:\x\b.flac"
    } else {
      "/x/b.flac"
    };
    assert_eq!(
      files_from_args(&[absolute.to_string()], Path::new("/ignored")),
      vec![PathBuf::from(absolute)]
    );
  }
}
