//! Two real processes on the local channel: the first claims it, the second finds it taken and asks it to
//! show itself, with its files, then exits. The test re-runs itself (no window, no icon, no shortcut).
//! The channel has a unique name: the user's real instance is never touched.

use riff_app::system::channel::{Claim, claim, notify_show};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use tokio::sync::mpsc;

const CHILD_LABEL: &str = "RIFF_TEST_CHILD_LABEL";

/// Role of the second process: does nothing when the test runs normally.
#[tokio::test]
async fn second_instance_role() {
  let Ok(label) = std::env::var(CHILD_LABEL) else {
    return;
  };
  let (tx, _rx) = mpsc::unbounded_channel();
  match claim(&label, tx).await.expect("claim") {
    Claim::Existing => {}
    Claim::Primary(_) => std::process::exit(3),
  }
  if notify_show(&label, vec!["a.mp3".into(), "b.flac".into()])
    .await
    .is_err()
  {
    std::process::exit(4);
  }
}

#[tokio::test]
async fn a_second_process_finds_the_first_asks_it_to_show_and_exits() {
  let label = format!("riff-two-process-{}", std::process::id());
  let (tx, mut rx) = mpsc::unbounded_channel();
  let Claim::Primary(_server) = claim(&label, tx).await.expect("claim") else {
    panic!("channel already taken")
  };

  let exe = std::env::current_exe().expect("test exe");
  let mut child = Command::new(exe)
    .args([
      "second_instance_role",
      "--exact",
      "--nocapture",
      "--test-threads=1",
    ])
    .env(CHILD_LABEL, &label)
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

  let paths = tokio::time::timeout(Duration::from_secs(5), rx.recv())
    .await
    .expect("timed out")
    .expect("show request received");
  assert_eq!(paths, vec![PathBuf::from("a.mp3"), PathBuf::from("b.flac")]);
}
