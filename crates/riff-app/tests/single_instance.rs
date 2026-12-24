//! Two real processes on the local channel: the first claims it, the second goes through the startup of a second
//! instance, hands over its files or its invite link, then exits. The test re-runs itself (no window, no icon, no
//! shortcut). The channel has a unique name: the user's real instance is never touched.

use riff_app::jam::code::JamCode;
use riff_app::system::Invite;
use riff_app::system::channel::{Claim, NAME_OVERRIDE_ENV, Opening, claim};
use riff_app::system::startup::{self, Launch, Outcome};
use riff_core::services::shared_list::SharedList;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use tokio::sync::mpsc;

/// Command line of the second process, one argument per line.
const CHILD_ARGS: &str = "RIFF_TEST_CHILD_ARGS";

/// Role of the second process: does nothing when the test runs normally.
#[test]
fn second_instance_role() {
  let Ok(args) = std::env::var(CHILD_ARGS) else {
    return;
  };
  let launch = Launch::read(args.lines().map(str::to_string).collect());
  match startup::acquire(&launch) {
    Outcome::Exit(0) => {}
    Outcome::Run => std::process::exit(3),
    Outcome::Exit(_) => std::process::exit(4),
  }
}

async fn second_process(label: &str, args: &str) {
  let exe = std::env::current_exe().expect("test exe");
  let mut child = Command::new(exe)
    .args([
      "second_instance_role",
      "--exact",
      "--nocapture",
      "--test-threads=1",
    ])
    .env(NAME_OVERRIDE_ENV, label)
    .env(CHILD_ARGS, args)
    .spawn()
    .expect("second process");
  let status = tokio::task::spawn_blocking(move || child.wait())
    .await
    .unwrap()
    .expect("wait");
  assert!(
    status.success(),
    "second process: {status:?} (3 = claimed the channel, 4 = send refused)"
  );
}

#[tokio::test]
async fn a_second_process_finds_the_first_hands_over_and_exits() {
  let label = format!("riff-two-process-{}", std::process::id());
  let (tx, mut rx) = mpsc::unbounded_channel();
  let Claim::Primary(_server) = claim(&label, tx).await.expect("claim") else {
    panic!("channel already taken")
  };
  let mut next = async || {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
      .await
      .expect("timed out")
      .expect("request received")
  };

  let files = if cfg!(windows) {
    [r"C:\music\a.mp3", r"C:\music\b.flac"]
  } else {
    ["/music/a.mp3", "/music/b.flac"]
  };
  second_process(&label, &files.join("\n")).await;
  assert_eq!(
    next().await,
    Opening::Files(files.map(PathBuf::from).to_vec())
  );

  // A trapped link: the file after it is not read.
  second_process(&label, "riff://jam/k7qm2x\n/music/a.mp3").await;
  let code = JamCode::parse("K7Q-M2X").expect("code");
  assert_eq!(next().await, Opening::Invite(Invite::Jam(code)));

  second_process(&label, "riff://playlist/1.Um9hZA.dQw4w9WgXcQ\n--scene\nx").await;
  let list = SharedList::new("Road", vec!["dQw4w9WgXcQ".into()]).expect("list");
  assert_eq!(next().await, Opening::Invite(Invite::Playlist(list)));

  // An unreadable one only shows the window.
  second_process(&label, "riff://jam/nope\n/music/a.mp3").await;
  assert_eq!(next().await, Opening::Files(Vec::new()));
}
