//! Local channel protocol: one JSON request per line, 64 KB at most, read with a timeout.

use super::Invite;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};

/// Maximum size of a line; the newline counts toward the read limit but not toward the line.
pub const MAX_LINE: usize = 64 * 1024;
/// Time granted to a client to send its whole line.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum number of files in a `show` request.
pub const MAX_PATHS: usize = 256;
const MAX_PATH_LEN: usize = 4096;
pub(super) const NOT_A_LINK: &str = "not an invite link";

/// Client request.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
  /// Second instance: show the window, with audio files to open.
  Show {
    #[serde(default)]
    paths: Vec<String>,
  },
  /// Second instance: an invite link was opened.
  Open { link: String },
  /// `riff lyrics`: receive the lyrics state at each change.
  Lyrics,
  /// `riff play` and the like: what a media key would do.
  Control { action: Control },
  /// `riff status`: the answer is one [`Status`].
  Status,
}

/// Action of a [`Request::Control`]. Volumes are percents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
  Play,
  Pause,
  Toggle,
  Next,
  Prev,
  Volume(u8),
  VolumeBy(i8),
}

/// The link carries the code of a jam: it is not written.
impl fmt::Debug for Request {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match self {
      Self::Show { paths } => f.debug_struct("Show").field("paths", paths).finish(),
      Self::Open { .. } => f.write_str("Open { .. }"),
      Self::Lyrics => f.write_str("Lyrics"),
      Self::Control { action } => write!(f, "Control({action:?})"),
      Self::Status => f.write_str("Status"),
    }
  }
}

/// Response to a `show` or `open` request, or rejection of an invalid request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Reply {
  pub ok: bool,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

impl Reply {
  #[must_use]
  pub const fn ok() -> Self {
    Self {
      ok: true,
      error: None,
    }
  }

  #[must_use]
  pub fn refused(error: &ProtocolError) -> Self {
    Self {
      ok: false,
      error: Some(error.to_string()),
    }
  }
}

/// Longest text of a [`Status`], in characters: the line stays far under [`MAX_LINE`].
pub const MAX_STATUS_CHARS: usize = 500;

/// Answer to `riff status`. Nothing playing: the texts are empty and the times 0.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
pub struct Status {
  pub playing: bool,
  pub title: String,
  pub artist: String,
  pub album: String,
  /// Seconds.
  pub position: f64,
  pub duration: f64,
  /// Percent.
  pub volume: u8,
}

/// State broadcast to `riff lyrics` clients.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct LyricsState {
  pub title: String,
  pub artist: String,
  /// Current lyrics line, empty between two lines.
  pub line: String,
  pub playing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
  #[error("line over {} bytes", MAX_LINE)]
  TooLarge,
  #[error("no complete line before the deadline")]
  Timeout,
  #[error("connection closed before a complete line")]
  Closed,
  #[error("invalid request: {0}")]
  Invalid(String),
  #[error("io error: {0}")]
  Io(std::io::ErrorKind),
}

impl Request {
  /// Rejects requests whose paths are excessive or contain a nul byte, and links that are not invitations.
  pub fn validate(self) -> Result<Self, ProtocolError> {
    if let Self::Open { link } = &self
      && Invite::from_link(link).is_none()
    {
      return Err(ProtocolError::Invalid(NOT_A_LINK.into()));
    }
    if let Self::Control { action } = self {
      let fits = match action {
        Control::Volume(percent) => percent <= 100,
        Control::VolumeBy(step) => (-100..=100).contains(&step),
        _ => true,
      };
      if !fits {
        return Err(ProtocolError::Invalid("volume out of range".into()));
      }
    }
    if let Self::Show { paths } = &self {
      if paths.len() > MAX_PATHS {
        return Err(ProtocolError::Invalid(format!(
          "more than {MAX_PATHS} paths"
        )));
      }
      if paths
        .iter()
        .any(|path| path.len() > MAX_PATH_LEN || path.contains('\0'))
      {
        return Err(ProtocolError::Invalid(
          "path too long or containing NUL".into(),
        ));
      }
    }
    Ok(self)
  }
}

/// Reads a bounded JSON line. The timeout covers the whole line: a client sending drop by drop is cut off too.
pub async fn read_request<R: AsyncRead + Unpin>(
  reader: &mut R,
  deadline: Duration,
) -> Result<Request, ProtocolError> {
  let line = tokio::time::timeout(deadline, read_line(reader))
    .await
    .map_err(|_| ProtocolError::Timeout)??;
  let request: Request =
    serde_json::from_slice(&line).map_err(|error| ProtocolError::Invalid(error.to_string()))?;
  request.validate()
}

async fn read_line<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>, ProtocolError> {
  let mut line = Vec::new();
  let mut limited = BufReader::new(reader.take(MAX_LINE as u64 + 1));
  limited
    .read_until(b'\n', &mut line)
    .await
    .map_err(|error| ProtocolError::Io(error.kind()))?;
  if line.last() == Some(&b'\n') {
    line.pop();
    return if line.len() > MAX_LINE {
      Err(ProtocolError::TooLarge)
    } else {
      Ok(line)
    };
  }
  if line.len() > MAX_LINE {
    Err(ProtocolError::TooLarge)
  } else {
    Err(ProtocolError::Closed)
  }
}

/// Serializes a value to a line ended by a newline.
#[must_use]
pub fn encode_line<T: Serialize>(value: &T) -> Vec<u8> {
  let mut bytes = serde_json::to_vec(value).unwrap_or_default();
  bytes.push(b'\n');
  bytes
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::io::AsyncWriteExt;

  const SHORT: Duration = Duration::from_millis(80);

  async fn read(bytes: &[u8]) -> Result<Request, ProtocolError> {
    let mut reader = bytes;
    read_request(&mut reader, READ_TIMEOUT).await
  }

  #[tokio::test]
  async fn parses_show_with_paths() {
    let request = read(b"{\"type\":\"show\",\"paths\":[\"C:\\\\a.mp3\",\"b.flac\"]}\n").await;
    assert_eq!(
      request,
      Ok(Request::Show {
        paths: vec!["C:\\a.mp3".into(), "b.flac".into()]
      })
    );
  }

  #[tokio::test]
  async fn show_without_paths_is_empty() {
    assert_eq!(
      read(b"{\"type\":\"show\"}\n").await,
      Ok(Request::Show { paths: vec![] })
    );
  }

  #[tokio::test]
  async fn parses_lyrics() {
    assert_eq!(read(b"{\"type\":\"lyrics\"}\n").await, Ok(Request::Lyrics));
  }

  #[tokio::test]
  async fn parses_the_requests_of_the_terminal_commands() {
    for (line, request) in [
      (r#"{"type":"status"}"#, Request::Status),
      (
        r#"{"type":"control","action":"toggle"}"#,
        Request::Control {
          action: Control::Toggle,
        },
      ),
      (
        r#"{"type":"control","action":{"volume":100}}"#,
        Request::Control {
          action: Control::Volume(100),
        },
      ),
      (
        r#"{"type":"control","action":{"volume_by":-100}}"#,
        Request::Control {
          action: Control::VolumeBy(-100),
        },
      ),
    ] {
      assert_eq!(read(format!("{line}\n").as_bytes()).await, Ok(request));
    }
    for action in [
      r#""stop""#,
      r#"{"volume":101}"#,
      r#"{"volume":-1}"#,
      r#"{"volume":NaN}"#,
      r#"{"volume":"nan"}"#,
      r#"{"volume_by":101}"#,
      r#"{"volume_by":-101}"#,
    ] {
      let line = format!("{{\"type\":\"control\",\"action\":{action}}}\n");
      assert!(
        matches!(read(line.as_bytes()).await, Err(ProtocolError::Invalid(_))),
        "{action}"
      );
    }
  }

  #[tokio::test]
  async fn rejects_a_line_that_is_not_json() {
    assert!(matches!(
      read(b"hello\n").await,
      Err(ProtocolError::Invalid(_))
    ));
  }

  #[tokio::test]
  async fn rejects_an_unknown_type() {
    assert!(matches!(
      read(b"{\"type\":\"format\"}\n").await,
      Err(ProtocolError::Invalid(_))
    ));
  }

  #[tokio::test]
  async fn rejects_invalid_utf8() {
    assert!(matches!(
      read(b"{\"type\":\"show\",\"paths\":[\"\xff\xfe\"]}\n").await,
      Err(ProtocolError::Invalid(_))
    ));
  }

  #[tokio::test]
  async fn rejects_a_line_without_newline_over_the_limit() {
    let bytes = vec![b'a'; MAX_LINE + 10];
    assert_eq!(read(&bytes).await, Err(ProtocolError::TooLarge));
  }

  #[tokio::test]
  async fn rejects_a_line_with_newline_over_the_limit() {
    let mut bytes = vec![b'a'; MAX_LINE + 1];
    bytes.push(b'\n');
    assert_eq!(read(&bytes).await, Err(ProtocolError::TooLarge));
  }

  #[tokio::test]
  async fn accepts_a_line_of_exactly_the_limit() {
    let head = b"{\"type\":\"lyrics\",\"pad\":\"";
    let tail = b"\"}";
    let mut bytes = head.to_vec();
    bytes.resize(MAX_LINE - tail.len(), b'a');
    bytes.extend_from_slice(tail);
    assert_eq!(bytes.len(), MAX_LINE);
    bytes.push(b'\n');
    assert_eq!(read(&bytes).await, Ok(Request::Lyrics));
  }

  #[tokio::test]
  async fn closed_connection_before_any_byte_is_closed() {
    assert_eq!(read(b"").await, Err(ProtocolError::Closed));
  }

  #[tokio::test]
  async fn line_cut_before_its_newline_is_closed() {
    assert_eq!(
      read(b"{\"type\":\"lyrics\"}").await,
      Err(ProtocolError::Closed)
    );
  }

  #[tokio::test]
  async fn silent_client_times_out() {
    let (mut server, _client) = tokio::io::duplex(64);
    assert_eq!(
      read_request(&mut server, SHORT).await,
      Err(ProtocolError::Timeout)
    );
  }

  #[tokio::test]
  async fn slow_client_times_out_even_if_it_sends_bytes() {
    let (mut server, mut client) = tokio::io::duplex(64);
    client.write_all(b"{\"type\":").await.unwrap();
    assert_eq!(
      read_request(&mut server, SHORT).await,
      Err(ProtocolError::Timeout)
    );
  }

  #[tokio::test]
  async fn rejects_too_many_paths() {
    let paths: Vec<String> = (0..=MAX_PATHS).map(|i| format!("{i}.mp3")).collect();
    let line = encode_line(&Request::Show { paths });
    assert!(matches!(read(&line).await, Err(ProtocolError::Invalid(_))));
  }

  #[tokio::test]
  async fn rejects_a_path_with_nul() {
    let line = encode_line(&Request::Show {
      paths: vec!["a\0b".into()],
    });
    assert!(matches!(read(&line).await, Err(ProtocolError::Invalid(_))));
  }

  #[tokio::test]
  async fn rejects_a_path_over_the_length_limit() {
    let line = encode_line(&Request::Show {
      paths: vec!["a".repeat(MAX_PATH_LEN + 1)],
    });
    assert!(matches!(read(&line).await, Err(ProtocolError::Invalid(_))));
  }

  async fn read_open(link: &str) -> Result<Request, ProtocolError> {
    read(&encode_line(&Request::Open { link: link.into() })).await
  }

  #[tokio::test]
  async fn parses_open_with_a_jam_link() {
    assert_eq!(
      read(b"{\"type\":\"open\",\"link\":\"riff://jam/K7Q-M2X\"}\n").await,
      Ok(Request::Open {
        link: "riff://jam/K7Q-M2X".into()
      })
    );
  }

  #[tokio::test]
  async fn parses_open_with_a_playlist_link_and_nothing_near_it() {
    let link = "riff://playlist/1.Um9hZA.dQw4w9WgXcQ";
    assert_eq!(
      read_open(link).await,
      Ok(Request::Open { link: link.into() })
    );
    let long = format!("riff://playlist/1.Um9hZA.{}", "A".repeat(10_000));
    for bad in [
      "riff://playlist/",
      "riff://playlist/2.Um9hZA.dQw4w9WgXcQ",
      "riff://playlist/1.Um9hZA.dQw4w9WgXc",
      &long,
    ] {
      assert!(
        matches!(read_open(bad).await, Err(ProtocolError::Invalid(_))),
        "{bad:.40}"
      );
    }
  }

  #[tokio::test]
  async fn rejects_open_without_a_jam_link() {
    let long = format!("riff://jam/{}", "A".repeat(10_000));
    for link in ["", "riff://jam/K7Q-M2", "C:\\a.mp3", "K7Q-M2X", &long] {
      assert!(
        matches!(read_open(link).await, Err(ProtocolError::Invalid(_))),
        "{link:.40}"
      );
    }
    assert!(matches!(
      read(b"{\"type\":\"open\"}\n").await,
      Err(ProtocolError::Invalid(_))
    ));
  }

  #[test]
  fn the_debug_of_a_request_never_shows_a_link() {
    let text = format!(
      "{:?}",
      Request::Open {
        link: "riff://jam/K7Q-M2X".into()
      }
    );
    assert!(!text.contains("K7Q") && !text.contains("riff:"), "{text}");
  }

  #[test]
  fn encoded_lines_hold_one_newline_at_the_end() {
    let line = encode_line(&LyricsState {
      title: "a\nb".into(),
      ..LyricsState::default()
    });
    assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1);
    assert_eq!(line.last(), Some(&b'\n'));
  }

  #[test]
  fn refusal_carries_the_reason() {
    let reply = Reply::refused(&ProtocolError::TooLarge);
    assert!(!reply.ok);
    assert!(reply.error.is_some_and(|error| error.contains("65536")));
  }
}
