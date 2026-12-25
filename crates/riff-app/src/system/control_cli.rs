//! `riff play`, `pause`, `toggle`, `next`, `prev`, `volume` and `status`: one request to the running Riff, never
//! starting it. Same executable as the app, detected before any window, like `riff lyrics`.

use super::channel::{self, ClientError};
use super::cli::{Term, clean};
use super::protocol::{Control, Status};
use crate::library::format_duration;
use std::io::{self, Write};
use std::time::Duration;

/// Time Riff has to take the command and answer.
const DEADLINE: Duration = Duration::from_secs(2);

const HELP: &str = "\
Usage: riff-app [command]

  (no command)            open Riff, with the audio files given
  play, pause, toggle     control the running Riff
  next, prev
  volume <0-100|+n|-n>    set or change the volume
  status [--json]         what is playing
  lyrics                  follow the current lyrics line
  --help, -h              this text
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
  Control(Control),
  Status { json: bool },
  Help,
}

/// `None`: not one of these commands, the app starts. `Some(Err)`: one of them with a wrong argument.
#[must_use]
pub fn parse(args: &[String]) -> Option<Result<Cli, String>> {
  let (word, rest) = args.split_first()?;
  let command = match word.as_str() {
    "play" => Cli::Control(Control::Play),
    "pause" => Cli::Control(Control::Pause),
    "toggle" => Cli::Control(Control::Toggle),
    "next" => Cli::Control(Control::Next),
    "prev" => Cli::Control(Control::Prev),
    "volume" => return Some(volume(rest)),
    "status" if rest == ["--json"] => return Some(Ok(Cli::Status { json: true })),
    "status" => Cli::Status { json: false },
    "--help" | "-h" => Cli::Help,
    _ => return None,
  };
  Some(if rest.is_empty() {
    Ok(command)
  } else {
    Err(format!("wrong argument after {word}"))
  })
}

fn volume(rest: &[String]) -> Result<Cli, String> {
  let wrong = || "volume takes one of 0-100, +n or -n".to_string();
  let [value] = rest else {
    return Err(wrong());
  };
  let (sign, digits) = match value.split_at_checked(1) {
    Some(("+", digits)) => (Some(1), digits),
    Some(("-", digits)) => (Some(-1), digits),
    _ => (None, value.as_str()),
  };
  // `parse` alone would take a second sign.
  let number = Some(digits)
    .filter(|digits| digits.bytes().all(|digit| digit.is_ascii_digit()))
    .and_then(|digits| digits.parse::<i8>().ok())
    .filter(|number| *number <= 100)
    .ok_or_else(wrong)?;
  Ok(Cli::Control(match sign {
    Some(sign) => Control::VolumeBy(sign * number),
    None => Control::Volume(number.unsigned_abs()),
  }))
}

/// What `status` prints. The texts come from files and the network: no escape sequence reaches the terminal.
fn told(status: Status, json: bool) -> String {
  let status = Status {
    title: clean(&status.title),
    artist: clean(&status.artist),
    album: clean(&status.album),
    ..status
  };
  if json {
    return serde_json::to_string(&status).unwrap_or_default() + "\n";
  }
  let what = [&status.artist, &status.title]
    .into_iter()
    .filter(|part| !part.is_empty())
    .map(String::as_str)
    .collect::<Vec<_>>()
    .join(" - ");
  if what.is_empty() {
    return format!("Nothing playing, volume {}%\n", status.volume);
  }
  let state = if status.playing { "Playing" } else { "Paused" };
  let mut time = format_duration(status.position);
  if status.duration > 0.0 {
    time = format!("{time} / {}", format_duration(status.duration));
  }
  format!("{state}: {what} ({time}), volume {}%\n", status.volume)
}

/// Sends the command to the Riff serving `label`. Returns the exit code.
pub async fn execute(
  label: &str,
  command: Cli,
  out: &mut impl Write,
  errors: &mut impl Write,
) -> i32 {
  let answered = tokio::time::timeout(DEADLINE, async {
    match command {
      Cli::Help => Ok(HELP.to_string()),
      Cli::Control(action) => channel::send_control(label, action)
        .await
        .map(|()| String::new()),
      Cli::Status { json } => channel::fetch_status(label)
        .await
        .map(|status| told(status, json)),
    }
  });
  let failure = match answered.await {
    Ok(Ok(text)) => {
      let written = out.write_all(text.as_bytes()).and_then(|()| out.flush());
      return i32::from(written.is_err());
    }
    Ok(Err(ClientError::Unreachable(_))) => "Riff is not running.".to_string(),
    Ok(Err(error)) => clean(&error.to_string()),
    Err(_) => "Riff did not answer.".to_string(),
  };
  let _ = writeln!(errors, "riff: {failure}");
  1
}

/// Runs a command of [`parse`]. Returns the exit code: 2 for a wrong argument.
pub fn run(command: Result<Cli, String>) -> i32 {
  // Attaches the console first: the Windows release has none, for the errors too.
  let (mut out, _) = Term::open();
  match command {
    Ok(command) => super::startup::runtime().block_on(execute(
      &channel::channel_name(),
      command,
      &mut out,
      &mut io::stderr(),
    )),
    Err(wrong) => {
      eprintln!("riff: {wrong}. See riff-app --help.");
      2
    }
  }
}

#[cfg(test)]
#[path = "control_cli_tests.rs"]
mod tests;
