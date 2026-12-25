use super::*;
use crate::system::channel::{Claim, Opening, claim};
use tokio::sync::mpsc;

fn read(args: &[&str]) -> Option<Result<Cli, String>> {
  let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
  parse(&args)
}

#[test]
fn each_command_is_read_from_its_exact_word() {
  let control = |control| Some(Ok(Cli::Control(control)));
  for (args, expected) in [
    (&["play"][..], control(Control::Play)),
    (&["pause"], control(Control::Pause)),
    (&["toggle"], control(Control::Toggle)),
    (&["next"], control(Control::Next)),
    (&["prev"], control(Control::Prev)),
    (&["volume", "0"], control(Control::Volume(0))),
    (&["volume", "100"], control(Control::Volume(100))),
    (&["volume", "+5"], control(Control::VolumeBy(5))),
    (&["volume", "-100"], control(Control::VolumeBy(-100))),
    (&["status"], Some(Ok(Cli::Status { json: false }))),
    (&["status", "--json"], Some(Ok(Cli::Status { json: true }))),
    (&["--help"], Some(Ok(Cli::Help))),
    (&["-h"], Some(Ok(Cli::Help))),
  ] {
    assert_eq!(read(args), expected, "{args:?}");
  }
  for args in [
    &[][..],
    &["Play"],
    &["plays"],
    &["play.mp3"],
    &["lyrics"],
    &["--tray"],
    &["a.mp3", "play"],
  ] {
    assert_eq!(read(args), None, "{args:?}");
  }
}

#[test]
fn a_wrong_argument_is_an_error_not_a_start_of_the_app() {
  for args in [
    &["play", "now"][..],
    &["status", "--xml"],
    &["status", "--json", "x"],
    &["volume"],
    &["volume", "101"],
    &["volume", "+101"],
    &["volume", "-101"],
    &["volume", "nan"],
    &["volume", "+-5"],
    &["volume", "++5"],
    &["volume", "1.5"],
    &["volume", ""],
    &["volume", "+"],
    &["volume", "5", "6"],
    &["volume", "99999999999999999999"],
  ] {
    assert!(matches!(read(args), Some(Err(_))), "{args:?}");
  }
}

fn label(test: &str) -> String {
  format!("riff-test-cli-{}-{test}", std::process::id())
}

async fn run(label: &str, command: Cli) -> (i32, String, String) {
  let (mut out, mut errors) = (Vec::new(), Vec::new());
  let code = execute(label, command, &mut out, &mut errors).await;
  let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
  (code, text(out), text(errors))
}

#[tokio::test]
async fn a_command_reaches_riff_and_status_is_one_line() {
  let label = label("served");
  let (openings, mut received) = mpsc::unbounded_channel();
  let Ok(Claim::Primary(server)) = claim(&label, openings).await else {
    panic!("the name {label} was already taken");
  };
  let next = run(&label, Cli::Control(Control::Next)).await;
  assert_eq!(next, (0, String::new(), String::new()));
  let taken = tokio::time::timeout(DEADLINE, received.recv()).await;
  assert_eq!(taken, Ok(Some(Opening::Control(Control::Next))));

  let status = |json| Cli::Status { json };
  let idle = run(&label, status(false)).await;
  assert_eq!(idle.1, "Nothing playing, volume 0%\n");
  server.publish_status(Status {
    playing: true,
    title: "Ti\u{1b}[31mtle\n".into(),
    artist: "Art\u{9b}ist".into(),
    album: "Album".into(),
    position: 12.3,
    duration: 200.0,
    volume: 80,
  });
  let line = run(&label, status(false)).await;
  assert_eq!(
    line.1,
    "Playing: Artist - Ti[31mtle (0:12 / 3:20), volume 80%\n"
  );
  let json = run(&label, status(true)).await;
  assert_eq!(
    json.1,
    "{\"playing\":true,\"title\":\"Ti[31mtle\",\"artist\":\"Artist\",\"album\":\"Album\",\
     \"position\":12.3,\"duration\":200.0,\"volume\":80}\n"
  );
}

#[tokio::test]
async fn without_riff_the_command_fails_and_starts_nothing() {
  for command in [Cli::Control(Control::Play), Cli::Status { json: true }] {
    let (code, out, errors) = run(&label("closed"), command).await;
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(errors.contains("not running"), "{errors}");
  }
}

#[tokio::test]
async fn the_help_names_every_command() {
  let (code, out, _) = run(&label("help"), Cli::Help).await;
  assert_eq!(code, 0);
  for word in [
    "play", "pause", "toggle", "next", "prev", "volume", "status", "lyrics",
  ] {
    assert!(out.contains(word), "{word}");
  }
}
