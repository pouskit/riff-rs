//! Startup: single instance, second instance, local channel shared with the rest of the application.

use super::channel::{self, Claim, Opening, Server};
use super::host::Report;
use super::protocol::{LyricsState, Status};
use super::{Invite, SystemEvent};
use crate::jam::link;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc;

/// Longest wait of a relaunched process for the one it replaces to leave the channel.
const REPLACED_WAIT: Duration = Duration::from_secs(5);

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

/// What the command line asks for. A `riff:` link comes from anyone (a web page): once one argument is one, no
/// other argument is read, so that a trapped link cannot slip in a flag or a file.
#[derive(Debug, PartialEq, Eq)]
pub enum Launch {
  Args(Vec<String>),
  /// `None`: a link that does not read.
  Link(Option<Invite>),
}

impl Launch {
  #[must_use]
  pub fn read(args: Vec<String>) -> Self {
    match args.iter().find(|arg| link::is_app_scheme(arg)) {
      Some(arg) => Self::Link(Invite::from_link(arg)),
      None => Self::Args(args),
    }
  }

  /// Arguments left to the rest of the startup: none with a link.
  #[must_use]
  pub fn args(&self) -> &[String] {
    match self {
      Self::Args(args) => args,
      Self::Link(_) => &[],
    }
  }

  fn invite(&self) -> Option<&Invite> {
    match self {
      Self::Args(_) => None,
      Self::Link(invite) => invite.as_ref(),
    }
  }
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

/// State given to `riff status`. No effect if this instance does not serve the channel.
pub fn publish_status(status: Status) {
  if let Some(server) = SERVER.get() {
    server.publish_status(status);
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

/// Events of this instance. A link given at its launch is the first one.
fn open_events(launch: &Launch) -> mpsc::UnboundedSender<SystemEvent> {
  let (tx, rx) = mpsc::unbounded_channel();
  if let Some(invite) = launch.invite() {
    let _ = tx.send(invite.clone().into());
  }
  if let Ok(mut slot) = RECEIVER.lock() {
    *slot = Some(rx);
  }
  tx
}

/// Relaunched process: the one it replaces may still hold the channel, which would make this one a second instance.
pub fn wait_for_replaced() {
  runtime().block_on(channel::wait_until_free(
    &channel::channel_name(),
    REPLACED_WAIT,
  ));
}

/// Takes the local channel. Second instance: asks the first to show itself, then returns [`Outcome::Exit`].
pub fn acquire(launch: &Launch) -> Outcome {
  let label = channel::channel_name();
  let (openings, mut received) = mpsc::unbounded_channel();
  let claim = runtime().block_on(channel::claim(&label, openings));
  match claim {
    Ok(Claim::Primary(server)) => {
      let tx = open_events(launch);
      let forward = tx.clone();
      runtime().spawn(async move {
        while let Some(opening) = received.recv().await {
          let event = match opening {
            Opening::Files(paths) => SystemEvent::Show(paths),
            Opening::Invite(invite) => invite.into(),
            Opening::Control(control) => SystemEvent::Control(control),
          };
          if forward.send(event).is_err() {
            break;
          }
        }
      });
      let _ = SENDER.set(tx);
      let _ = SERVER.set(server);
      Outcome::Run
    }
    // Session launch while an instance is already running: nothing to show, the window must not pop up.
    Ok(Claim::Existing) if super::autostart::is_tray_launch(launch.args()) => Outcome::Exit(0),
    Ok(Claim::Existing) => {
      let sent = runtime().block_on(async {
        if let Some(invite) = launch.invite() {
          return channel::notify_open(&label, invite.app_link()).await;
        }
        let cwd = std::env::current_dir().unwrap_or_default();
        let files = files_from_args(launch.args(), &cwd)
          .into_iter()
          .map(|path| path.to_string_lossy().into_owned())
          .collect();
        channel::notify_show(&label, files).await
      });
      match sent {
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
      if launch.invite().is_some() {
        // The link of this launch still gets its question.
        drop(open_events(launch));
      }
      Outcome::Run
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::jam::code::JamCode;
  use riff_core::services::shared_list::SharedList;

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

  fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
  }

  #[test]
  fn a_link_is_the_only_argument_read() {
    let code = JamCode::parse("K7Q-M2X").expect("code");
    for args in [
      &["riff://jam/K7Q-M2X"][..],
      &["riff://jam/K7Q-M2X", "--scene", "x"],
      &["lyrics", "riff://jam/K7Q-M2X"],
      &["--bench-scroll", "a.mp3", "RIFF://JAM/k7qm2x"],
    ] {
      let launch = Launch::read(strings(args));
      assert_eq!(
        launch,
        Launch::Link(Some(Invite::Jam(code.clone()))),
        "{args:?}"
      );
      assert!(launch.args().is_empty());
    }
  }

  #[test]
  fn a_playlist_link_is_the_only_argument_read_and_its_launch_opens_it() {
    let list = SharedList::new("Road", vec!["dQw4w9WgXcQ".into()]).expect("list");
    let link = "riff://playlist/1.Um9hZA.dQw4w9WgXcQ";
    for args in [
      &[link, "--scene", "x"][..],
      &["--bench-scroll", "a.mp3", link],
    ] {
      let launch = Launch::read(strings(args));
      let invite = Invite::Playlist(list.clone());
      assert_eq!(launch, Launch::Link(Some(invite)), "{args:?}");
      assert!(launch.args().is_empty());
    }
    drop(open_events(&Launch::read(strings(&[link]))));
    let mut events = take_events().expect("receiver");
    assert_eq!(events.try_recv(), Ok(SystemEvent::OpenPlaylist(list)));
  }

  #[test]
  fn an_unreadable_link_still_drops_the_other_arguments() {
    for args in [
      &["riff://jam/nope", "--dev"][..],
      &["lyrics", "riff:", "a.mp3"],
      &["riff://jam/K7Q-M2X\" --scene"],
    ] {
      let launch = Launch::read(strings(args));
      assert_eq!(launch, Launch::Link(None), "{args:?}");
      assert!(launch.args().is_empty());
    }
  }

  #[test]
  fn without_a_link_the_arguments_are_untouched() {
    let args = strings(&["--dev", "riffjam.mp3", "C:\\riff: a.mp3"]);
    assert_eq!(Launch::read(args.clone()).args(), args);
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
