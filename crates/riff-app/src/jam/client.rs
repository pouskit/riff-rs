//! Guest network task: admission, state reception, reconnection.

use super::protocol::{self, ClientMsg, DecodeError, HostMsg, MAX_FRAME, RateLimit, Refusal};
use super::sync::{self, ClockSync};
use super::transport::{Dialer, Lookup, Target, Transport, TransportError};
use super::{
  AbortOnDrop, CLOSE_TIMEOUT, EndCause, HANDSHAKE_TIMEOUT, JamEvent, JamOut,
  MAX_HOST_FRAMES_PER_SEC, PEER_SILENCE, PING_BURST, PING_EVERY, RECONNECT_DELAYS, millis_since,
};
use std::future::Future;
use std::pin::pin;
use std::time::{Duration, Instant};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

/// Delays and bounds of the guest task; tests shorten them.
#[derive(Debug, Clone)]
pub struct ClientConfig {
  pub handshake_timeout: Duration,
  pub peer_silence: Duration,
  pub close_timeout: Duration,
  pub max_frames_per_sec: u32,
  pub ping_every: Duration,
  pub ping_burst: [Duration; 3],
  pub reconnect_delays: [Duration; 3],
}

impl Default for ClientConfig {
  fn default() -> Self {
    Self {
      handshake_timeout: HANDSHAKE_TIMEOUT,
      peer_silence: PEER_SILENCE,
      close_timeout: CLOSE_TIMEOUT,
      max_frames_per_sec: MAX_HOST_FRAMES_PER_SEC,
      ping_every: PING_EVERY,
      ping_burst: PING_BURST,
      reconnect_delays: RECONNECT_DELAYS,
    }
  }
}

type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// Admitted connection: direct write, read by a task that returns the decoded messages.
struct Session {
  writer: Writer,
  frames: mpsc::UnboundedReceiver<HostMsg>,
  _reader: AbortOnDrop,
}

/// `welcome` response, with the local reception instant.
struct Welcome {
  you: u32,
  participants: Vec<protocol::Participant>,
  queue: protocol::QueueState,
  playback: protocol::PlaybackState,
}

enum Failure {
  Refused(Refusal),
  Transport(String),
  Lost,
}

enum Outcome {
  Stopped,
  HostEnded,
  /// Removed by the host: no reconnection.
  Kicked,
  Lost,
}

pub(super) async fn run(
  transport: Transport,
  ticket: String,
  name: String,
  cfg: ClientConfig,
  events: mpsc::UnboundedSender<JamEvent>,
  mut commands: mpsc::UnboundedReceiver<JamOut>,
) -> EndCause {
  let cause = join(&transport, &ticket, &name, cfg, &events, &mut commands).await;
  let _ = events.send(JamEvent::Ended(cause.clone()));
  cause
}

async fn join(
  transport: &Transport,
  ticket: &str,
  name: &str,
  cfg: ClientConfig,
  events: &mpsc::UnboundedSender<JamEvent>,
  commands: &mut mpsc::UnboundedReceiver<JamOut>,
) -> EndCause {
  let Ok(lookup) = transport.classify(ticket) else {
    return EndCause::InvalidTicket;
  };
  // The access point is bound before resolution: a short code is read through its DNS resolver and its TLS.
  let dialer = match transport.dialer().await {
    Ok(dialer) => dialer,
    Err(err) => return EndCause::Transport(err.to_string()),
  };
  let target = match interruptible(commands, dialer.resolve(&lookup)).await {
    Some(Ok(target)) => target,
    other => {
      dialer.close().await;
      return other.map_or(EndCause::Stopped, |result| match result {
        Err(err) => resolve_cause(err),
        Ok(_) => EndCause::Lost,
      });
    }
  };
  let mut guest = Guest {
    dialer,
    lookup,
    target,
    name: protocol::sanitize_name(name),
    cfg,
    epoch: Instant::now(),
    clock: ClockSync::default(),
    events: events.clone(),
  };
  let cause = guest.session(commands).await;
  guest.dialer.close().await;
  cause
}

/// End cause when the input leads to no host.
fn resolve_cause(err: TransportError) -> EndCause {
  match err {
    TransportError::InvalidTicket => EndCause::InvalidTicket,
    TransportError::NotFound => EndCause::CodeNotFound,
    TransportError::Stale => EndCause::CodeStale,
    other => EndCause::Transport(other.to_string()),
  }
}

/// Reads a code again during a reconnection. Returns why the code leads nowhere, if it does.
/// The host keeps its key for the whole jam: another one is someone else, who published under the same code.
fn retarget(target: &mut Target, resolved: Result<Target, TransportError>) -> Option<EndCause> {
  match resolved {
    Ok(found) if found.same_host(target) => {
      *target = found;
      None
    }
    Ok(_) => Some(EndCause::CodeNotFound),
    Err(err @ (TransportError::NotFound | TransportError::Stale)) => Some(resolve_cause(err)),
    Err(_) => None,
  }
}

struct Guest {
  dialer: Dialer,
  /// Guest input: a short code is resolved again after a reconnection failure.
  lookup: Lookup,
  target: Target,
  name: String,
  cfg: ClientConfig,
  epoch: Instant,
  clock: ClockSync,
  events: mpsc::UnboundedSender<JamEvent>,
}

/// Waits for `fut`; `None` if the application asks to stop (or disappears) in the meantime. The other
/// commands are dropped: the application already blocks them while offline.
async fn interruptible<F: Future>(
  commands: &mut mpsc::UnboundedReceiver<JamOut>,
  fut: F,
) -> Option<F::Output> {
  let mut fut = pin!(fut);
  loop {
    tokio::select! {
      output = &mut fut => return Some(output),
      command = commands.recv() => match command {
        Some(JamOut::Stop) | None => return None,
        Some(_) => {}
      },
    }
  }
}

async fn send(writer: &mut Writer, message: &ClientMsg, timeout: Duration) -> bool {
  let Ok(body) = protocol::encode(message) else {
    return false;
  };
  matches!(
    tokio::time::timeout(timeout, protocol::write_frame(writer, &body)).await,
    Ok(Ok(()))
  )
}

/// Reads the host's messages: rate, silence, version; the end of the channel signals the loss of the link.
async fn read_loop(
  mut reader: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
  frames: mpsc::UnboundedSender<HostMsg>,
  cfg: ClientConfig,
) {
  let mut limit = RateLimit::new(cfg.max_frames_per_sec);
  let mut first = true;
  loop {
    let frame = tokio::time::timeout(
      cfg.peer_silence,
      protocol::read_frame(&mut reader, MAX_FRAME),
    )
    .await;
    let Ok(Ok(Some(body))) = frame else {
      return;
    };
    if !limit.allow(Instant::now()) {
      tracing::debug!("jam: host over the frame rate limit");
      return;
    }
    let was_first = std::mem::replace(&mut first, false);
    match protocol::decode::<HostMsg>(&body) {
      Ok(HostMsg::Unknown) => tracing::debug!("jam: unknown message ignored"),
      Ok(message) => {
        if frames.send(message).is_err() {
          return;
        }
      }
      Err(DecodeError::Version(version)) => {
        tracing::debug!(version, "jam: unsupported protocol version");
        // Reply to our `hello` in another version: `establish` turns it into a version refusal.
        if was_first {
          let _ = frames.send(HostMsg::Refused {
            reason: Refusal::Version,
          });
        }
        return;
      }
      Err(DecodeError::Json(err)) => {
        tracing::debug!(%err, "jam: invalid frame");
        return;
      }
    }
  }
}

impl Guest {
  fn emit(&self, event: JamEvent) {
    let _ = self.events.send(event);
  }

  fn guest_ms(&self) -> u64 {
    millis_since(self.epoch, Instant::now())
  }

  /// Connection, `hello`, then `welcome` or `refused`.
  async fn establish(&mut self) -> Result<(Session, Welcome), Failure> {
    let link = self
      .dialer
      .connect(&self.target)
      .await
      .map_err(|err| match err {
        TransportError::Closed => Failure::Lost,
        other => Failure::Transport(other.to_string()),
      })?;
    let mut writer = link.writer;
    let (frames_tx, mut frames) = mpsc::unbounded_channel();
    let reader = AbortOnDrop(tokio::spawn(read_loop(
      link.reader,
      frames_tx,
      self.cfg.clone(),
    )));
    let hello = ClientMsg::Hello {
      room: self.target.room.to_hex(),
      name: self.name.clone(),
      app: concat!("riff-rs/", env!("CARGO_PKG_VERSION")).to_string(),
      blind: true,
    };
    if !send(&mut writer, &hello, self.cfg.handshake_timeout).await {
      return Err(Failure::Lost);
    }
    let reply = tokio::time::timeout(self.cfg.handshake_timeout, frames.recv()).await;
    match reply {
      Ok(Some(HostMsg::Welcome {
        you,
        host_ms,
        participants,
        queue,
        playback,
      })) => {
        self.clock.seed(host_ms, self.guest_ms());
        Ok((
          Session {
            writer,
            frames,
            _reader: reader,
          },
          Welcome {
            you,
            participants,
            queue,
            playback,
          },
        ))
      }
      Ok(Some(HostMsg::Refused { reason })) => Err(Failure::Refused(reason)),
      _ => Err(Failure::Lost),
    }
  }

  fn anchor(&self, at_ms: u64) -> Instant {
    sync::host_to_local(
      at_ms,
      self.clock.offset().unwrap_or(0),
      self.epoch,
      Instant::now(),
    )
  }

  /// First connection, then successive sessions as long as reconnection succeeds.
  async fn session(&mut self, commands: &mut mpsc::UnboundedReceiver<JamOut>) -> EndCause {
    let first = match interruptible(commands, self.establish()).await {
      None => return EndCause::Stopped,
      Some(Ok(established)) => established,
      Some(Err(failure)) => return failure.into_cause(),
    };
    let mut current = first;
    loop {
      let (session, welcome) = current;
      let anchor = self.anchor(welcome.playback.at_ms);
      self.emit(JamEvent::Joined {
        you: welcome.you,
        participants: welcome.participants,
        queue: welcome.queue,
        playback: welcome.playback,
        anchor,
      });
      match self.run_session(session, commands).await {
        Outcome::Stopped => return EndCause::Stopped,
        Outcome::HostEnded => return EndCause::HostEnded,
        Outcome::Kicked => return EndCause::Refused(Refusal::Kicked),
        Outcome::Lost => {}
      }
      current = match self.reconnect(commands).await {
        Ok(established) => established,
        Err(cause) => return cause,
      };
    }
  }

  /// Three attempts spaced by `reconnect_delays`; `Err` carries the end cause. A code that no longer resolves does not
  /// condemn the target already known (code changed or buried by a third party, host still there): it is tried
  /// anyway, and `CodeNotFound` is returned only if everything fails after a last read without packet.
  async fn reconnect(
    &mut self,
    commands: &mut mpsc::UnboundedReceiver<JamOut>,
  ) -> Result<(Session, Welcome), EndCause> {
    let mut unresolved = None;
    for (index, delay) in self.cfg.reconnect_delays.into_iter().enumerate() {
      let attempt = u8::try_from(index + 1).unwrap_or(u8::MAX);
      self.emit(JamEvent::Reconnecting { attempt });
      if interruptible(commands, tokio::time::sleep(delay))
        .await
        .is_none()
      {
        return Err(EndCause::Stopped);
      }
      // An attempt already failed: the host may have changed address or code, or the jam is over.
      if index > 0 {
        match interruptible(commands, self.dialer.resolve(&self.lookup)).await {
          None => return Err(EndCause::Stopped),
          Some(resolved) => unresolved = retarget(&mut self.target, resolved),
        }
      }
      match interruptible(commands, self.establish()).await {
        None => return Err(EndCause::Stopped),
        Some(Ok(established)) => return Ok(established),
        Some(Err(Failure::Refused(reason))) => return Err(EndCause::Refused(reason)),
        Some(Err(_)) => {}
      }
    }
    Err(unresolved.unwrap_or(EndCause::Lost))
  }

  async fn run_session(
    &mut self,
    mut session: Session,
    commands: &mut mpsc::UnboundedReceiver<JamOut>,
  ) -> Outcome {
    let started = tokio::time::Instant::now();
    let mut pings_sent = 0usize;
    let mut next_ping = started + self.cfg.ping_burst[0];
    let timeout = self.cfg.handshake_timeout;
    loop {
      tokio::select! {
        message = session.frames.recv() => match message {
          None => return Outcome::Lost,
          Some(HostMsg::End { .. }) => return Outcome::HostEnded,
          Some(HostMsg::Refused { reason: Refusal::Kicked }) => return Outcome::Kicked,
          Some(message) => self.on_host_message(message),
        },
        command = commands.recv() => {
          let message = match command {
            Some(JamOut::Command { id, op }) => ClientMsg::Cmd { id, op },
            Some(JamOut::Answer { n, choice, ms }) => ClientMsg::Answer { n, choice, ms },
            Some(JamOut::Report { uid }) => ClientMsg::Report {
              kind: protocol::ReportKind::ResolveFailed,
              uid,
            },
            Some(JamOut::Stop) | None => {
              let close = async {
                send(&mut session.writer, &ClientMsg::Bye, timeout).await;
                let _ = session.writer.shutdown().await;
              };
              let _ = tokio::time::timeout(self.cfg.close_timeout, close).await;
              return Outcome::Stopped;
            }
            Some(_) => continue,
          };
          if !send(&mut session.writer, &message, timeout).await {
            return Outcome::Lost;
          }
        },
        () = tokio::time::sleep_until(next_ping) => {
          let ping = ClientMsg::Ping { t0: self.guest_ms() };
          if !send(&mut session.writer, &ping, timeout).await {
            return Outcome::Lost;
          }
          pings_sent += 1;
          next_ping = match self.cfg.ping_burst.get(pings_sent) {
            Some(offset) => started + *offset,
            None => tokio::time::Instant::now() + self.cfg.ping_every,
          };
        },
      }
    }
  }

  fn on_host_message(&mut self, message: HostMsg) {
    match message {
      HostMsg::Queue(queue) => self.emit(JamEvent::Queue(queue)),
      HostMsg::Playback(state) => {
        let anchor = self.anchor(state.at_ms);
        self.emit(JamEvent::Playback { state, anchor });
      }
      HostMsg::Participants { list } => self.emit(JamEvent::Participants(list)),
      HostMsg::Notice(notice) => self.emit(JamEvent::Notice(notice)),
      HostMsg::Blind(blind) => self.emit(JamEvent::Blind(blind)),
      HostMsg::Rejected { id, reason } => self.emit(JamEvent::Rejected { id, reason }),
      HostMsg::Pong { t0, t1 } => {
        let t2 = self.guest_ms();
        self.clock.add(t0, t1, t2);
      }
      HostMsg::Welcome { .. }
      | HostMsg::Refused { .. }
      | HostMsg::End { .. }
      | HostMsg::Unknown => {}
    }
  }
}

impl Failure {
  fn into_cause(self) -> EndCause {
    match self {
      Self::Refused(reason) => EndCause::Refused(reason),
      Self::Transport(err) => EndCause::Transport(err),
      Self::Lost => EndCause::Lost,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::super::memory::Hub;
  use super::*;

  /// The rendezvous key comes from a short code, that others may guess: only the host of this jam is trusted again.
  #[test]
  fn a_reconnection_never_moves_to_another_host() {
    let transport = Transport::Memory(Hub::new());
    let room = |digit: &str| digit.repeat(32);
    let parse = |ticket: String| transport.parse(&ticket).unwrap();
    let mut target = parse(format!("riffmem1-{}", room("a")));
    let foreign = parse(format!("riffmem2-{}", room("b")));
    assert_eq!(
      retarget(&mut target, Ok(foreign)),
      Some(EndCause::CodeNotFound)
    );
    assert_eq!(target.room.to_hex(), room("a"), "the known host stays");
    let same = parse(format!("riffmem1-{}", room("a")));
    assert_eq!(retarget(&mut target, Ok(same)), None);
    assert_eq!(
      retarget(&mut target, Err(TransportError::Stale)),
      Some(EndCause::CodeStale)
    );
    assert_eq!(
      retarget(&mut target, Err(TransportError::Unreachable)),
      None
    );
  }
}
