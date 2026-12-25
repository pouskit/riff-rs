//! Host network task: admission, broadcast, guest commands.

use super::protocol::{
  self, BlindWire, ClientMsg, DecodeError, EndReason, HostMsg, MAX_FRAME, MAX_HELLO_FRAME, Notice,
  NoticeKind, PROTOCOL_VERSION, Participant, PlaybackState, QueueState, RateLimit, Refusal,
  RejectReason,
};
use super::transport::{Link, Listener, Room, Transport};
use super::{
  ALONE_GRACE, AbortOnDrop, CLOSE_TIMEOUT, EndCause, GUEST_CHANNEL, HANDSHAKE_TIMEOUT, JamEvent,
  JamOut, KICK_GRACE, MAX_BYTES_PER_SEC, MAX_FRAMES_PER_SEC, MAX_NOTICES_PER_SEC, MAX_PARTICIPANTS,
  MAX_PENDING, MAX_STARTS_PER_SEC, PEER_SILENCE, PLAYBACK_WINDOW, QUEUE_BYTES_PER_SEC,
  QUEUE_WINDOW, REFUSE_DELAY, millis_since,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

/// Delays and bounds of the host task; tests shorten them.
#[derive(Debug, Clone)]
pub struct HostConfig {
  pub handshake_timeout: Duration,
  pub peer_silence: Duration,
  pub refuse_delay: Duration,
  pub close_timeout: Duration,
  pub max_frames_per_sec: u32,
  pub guest_channel: usize,
  pub max_participants: usize,
  pub max_pending: usize,
  /// Wait before closing a jam that had guests and has none left.
  pub alone_grace: Duration,
  /// Time left to tell an excluded guest before its link is cut.
  pub kick_grace: Duration,
}

impl Default for HostConfig {
  fn default() -> Self {
    Self {
      handshake_timeout: HANDSHAKE_TIMEOUT,
      peer_silence: PEER_SILENCE,
      refuse_delay: REFUSE_DELAY,
      close_timeout: CLOSE_TIMEOUT,
      max_frames_per_sec: MAX_FRAMES_PER_SEC,
      guest_channel: GUEST_CHANNEL,
      max_participants: MAX_PARTICIPANTS,
      max_pending: MAX_PENDING,
      alone_grace: ALONE_GRACE,
      kick_grace: KICK_GRACE,
    }
  }
}

type Outbox = mpsc::Sender<Arc<[u8]>>;
type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// Messages from the subtasks to the main loop.
enum Inner {
  /// Successful handshake; the loop decides on admission.
  Admit(Box<Admission>),
  Msg(u32, ClientMsg),
  Gone(u32),
}

struct Admission {
  blind: bool,
  reader: Reader,
  writer: Writer,
  peer: String,
  identity: String,
  name: String,
}

struct Guest {
  blind: bool,
  name: String,
  identity: String,
  outbox: Outbox,
  writer: JoinHandle<()>,
  _reader: AbortOnDrop,
}

struct Host {
  cfg: HostConfig,
  epoch: Instant,
  events: mpsc::UnboundedSender<JamEvent>,
  inner: mpsc::UnboundedSender<Inner>,
  name: String,
  next_id: u32,
  guests: HashMap<u32, Guest>,
  /// Identities excluded from this jam.
  kicked: HashSet<String>,
  /// True as soon as a guest was admitted: a jam that never had one is never closed for solitude.
  ever_guest: bool,
  /// Instant when the guest list became empty (after at least one guest).
  alone_since: Option<Instant>,
  queue: QueueState,
  playback: PlaybackState,
  /// States pending broadcast: only the last value counts.
  pending: Pending,
  notices: RateLimit,
  /// Messages of the blind test under way, for who arrives during it.
  blind: Vec<BlindWire>,
}

/// Batching of broadcast states: one frame per window at most, the first without wait.
#[derive(Default)]
struct Pending {
  queue: Option<QueueState>,
  playback: Option<PlaybackState>,
  queue_sent: Option<Instant>,
  playback_sent: Option<Instant>,
  /// Size of the last queue sent.
  queue_bytes: usize,
}

/// Wait after a queue of `bytes`.
fn queue_window(bytes: usize) -> Duration {
  QUEUE_WINDOW.max(Duration::from_secs_f64(
    bytes as f64 / QUEUE_BYTES_PER_SEC as f64,
  ))
}

impl Pending {
  /// Instant when a pending frame can leave.
  fn deadline(&self) -> Option<Instant> {
    let queue = self.queue.as_ref().map(|_| {
      self
        .queue_sent
        .map_or_else(Instant::now, |at| at + queue_window(self.queue_bytes))
    });
    let playback = self.playback.as_ref().map(|_| {
      self
        .playback_sent
        .map_or_else(Instant::now, |at| at + PLAYBACK_WINDOW)
    });
    match (queue, playback) {
      (Some(a), Some(b)) => Some(a.min(b)),
      (a, b) => a.or(b),
    }
  }
}

pub(super) async fn run(
  transport: Transport,
  name: String,
  cfg: HostConfig,
  events: mpsc::UnboundedSender<JamEvent>,
  mut commands: mpsc::UnboundedReceiver<JamOut>,
) -> EndCause {
  let end = |cause: EndCause| {
    let _ = events.send(JamEvent::Ended(cause.clone()));
    cause
  };
  let room = match Room::random() {
    Ok(room) => room,
    Err(err) => return end(EndCause::Transport(err.to_string())),
  };
  // `listen` can wait for the relay several seconds: a stop requested during that time cuts immediately.
  // The other commands are replayed once the host is ready.
  let mut early = Vec::new();
  let listening = transport.listen(room);
  tokio::pin!(listening);
  let mut listener = loop {
    tokio::select! {
      result = &mut listening => match result {
        Ok(listener) => break listener,
        Err(err) => return end(EndCause::Transport(err.to_string())),
      },
      out = commands.recv() => match out {
        Some(JamOut::Stop) | None => return end(EndCause::Stopped),
        Some(out) => early.push(out),
      },
    }
  };
  let _ = events.send(JamEvent::Hosting {
    ticket: listener.ticket().to_string(),
  });
  if !listener.relay_reached() {
    let _ = events.send(JamEvent::RelayUnreachable);
  }
  let mut codes = listener.codes();
  let (inner_tx, mut inner_rx) = mpsc::unbounded_channel();
  let mut pending = JoinSet::new();
  let mut host = Host {
    cfg: cfg.clone(),
    epoch: Instant::now(),
    events: events.clone(),
    inner: inner_tx,
    name: protocol::sanitize_name(&name),
    next_id: 1,
    guests: HashMap::new(),
    kicked: HashSet::new(),
    ever_guest: false,
    alone_since: None,
    queue: QueueState::default(),
    playback: PlaybackState::default(),
    pending: Pending::default(),
    notices: RateLimit::new(MAX_NOTICES_PER_SEC),
    blind: Vec::new(),
  };
  for out in early {
    host.on_out(out);
  }
  let cause = loop {
    let flush_in = host
      .pending
      .deadline()
      .map(|at| at.saturating_duration_since(Instant::now()));
    let alone_in = host
      .alone_deadline()
      .map(|at| at.saturating_duration_since(Instant::now()));
    tokio::select! {
      () = tokio::time::sleep(flush_in.unwrap_or_default()), if flush_in.is_some() => host.flush(),
      () = tokio::time::sleep(alone_in.unwrap_or_default()), if alone_in.is_some() => {
        // An arrival already posted (or a departure) goes before the decision.
        while let Ok(message) = inner_rx.try_recv() {
          host.on_inner(message);
        }
        if host.alone_deadline().is_some_and(|at| at <= Instant::now()) {
          if pending.is_empty() {
            break EndCause::Alone;
          }
          // Handshake in progress: the arriving guest is not cut off, we rearm.
          host.alone_since = Some(Instant::now());
        }
      },
      incoming = listener.accept() => match incoming {
        None => break EndCause::Transport("closed".to_string()),
        Some(Ok(link)) => {
          if pending.len() >= cfg.max_pending {
            tracing::debug!(peer = %link.peer, "jam: too many pending handshakes");
          } else {
            pending.spawn(handshake(link, room, cfg.clone(), host.inner.clone()));
          }
        }
        Some(Err(err)) => tracing::debug!(%err, "jam: accept failed"),
      },
      ticket = codes.changed() => {
        let _ = events.send(JamEvent::CodeChanged { ticket });
      },
      Some(message) = inner_rx.recv() => host.on_inner(message),
      Some(_) = pending.join_next(), if !pending.is_empty() => {},
      out = commands.recv() => match out {
        Some(JamOut::Stop) | None => break EndCause::Stopped,
        Some(out) => host.on_out(out),
      },
    }
  };
  host.shutdown().await;
  listener_close(listener, cfg.close_timeout).await;
  end(cause)
}

async fn listener_close(listener: Listener, timeout: Duration) {
  if tokio::time::timeout(timeout, listener.close())
    .await
    .is_err()
  {
    tracing::debug!("jam: listener close timed out");
  }
}

/// Reads the `hello`, checks version and room, then hands the link to the main loop.
async fn handshake(link: Link, room: Room, cfg: HostConfig, inner: mpsc::UnboundedSender<Inner>) {
  let Link {
    mut reader,
    mut writer,
    peer,
    identity,
  } = link;
  let Ok(Ok(Some(body))) = tokio::time::timeout(
    cfg.handshake_timeout,
    protocol::read_frame(&mut reader, MAX_HELLO_FRAME),
  )
  .await
  else {
    return;
  };
  let hello = match protocol::decode::<ClientMsg>(&body) {
    Ok(ClientMsg::Hello {
      room, name, blind, ..
    }) => (room, name, blind),
    Err(DecodeError::Version(version)) => {
      let version = u32::try_from(version).unwrap_or(PROTOCOL_VERSION);
      return refuse(
        &mut writer,
        Refusal::Version,
        version,
        cfg.handshake_timeout,
      )
      .await;
    }
    _ => return,
  };
  let valid = Room::from_hex(&hello.0).is_some_and(|given| given.ct_eq(&room));
  if !valid {
    refuse(
      &mut writer,
      Refusal::Room,
      PROTOCOL_VERSION,
      cfg.handshake_timeout,
    )
    .await;
    tokio::time::sleep(cfg.refuse_delay).await;
    return;
  }
  tracing::debug!(%peer, "jam: handshake done");
  let admission = Admission {
    reader,
    writer,
    peer,
    identity,
    name: protocol::sanitize_name(&hello.1),
    blind: hello.2,
  };
  let _ = inner.send(Inner::Admit(Box::new(admission)));
}

/// `version` is that of the envelope: for `Refusal::Version`, that of the `hello`, which the peer can decode.
/// A peer that does not read is given up after `timeout`.
async fn refuse(writer: &mut Writer, reason: Refusal, version: u32, timeout: Duration) {
  let farewell = async {
    if let Ok(body) = protocol::encode_versioned(&HostMsg::Refused { reason }, version) {
      let _ = protocol::write_frame(writer, &body).await;
    }
    let _ = writer.shutdown().await;
  };
  if tokio::time::timeout(timeout, farewell).await.is_err() {
    tracing::debug!("jam: the refused peer does not read");
  }
}

/// Writes the frames of the queue until it closes, then closes the write direction.
async fn write_loop(mut writer: Writer, mut outbox: mpsc::Receiver<Arc<[u8]>>) {
  while let Some(body) = outbox.recv().await {
    if protocol::write_frame(&mut writer, &body).await.is_err() {
      break;
    }
  }
  let _ = writer.shutdown().await;
}

/// Reads a guest's frames: rate, silence, `ping` answered on the spot, the rest to the main loop.
async fn guest_reader(
  id: u32,
  mut reader: Reader,
  outbox: Outbox,
  inner: mpsc::UnboundedSender<Inner>,
  cfg: HostConfig,
  epoch: Instant,
) {
  let mut limit = RateLimit::new(cfg.max_frames_per_sec);
  let mut bytes = RateLimit::new(MAX_BYTES_PER_SEC);
  let mut starts = RateLimit::new(MAX_STARTS_PER_SEC);
  loop {
    let frame = tokio::time::timeout(
      cfg.peer_silence,
      protocol::read_frame(&mut reader, MAX_FRAME),
    )
    .await;
    let Ok(Ok(Some(body))) = frame else {
      break;
    };
    let now = Instant::now();
    if !limit.allow(now) || !bytes.spend(body.len(), now) {
      tracing::debug!(id, "jam: guest over the frame rate limit");
      break;
    }
    match protocol::decode::<ClientMsg>(&body) {
      Ok(ClientMsg::Ping { t0 }) => {
        let pong = HostMsg::Pong {
          t0,
          t1: millis_since(epoch, Instant::now()),
        };
        let sent = protocol::encode(&pong).is_ok_and(|body| outbox.try_send(body).is_ok());
        if !sent {
          break;
        }
      }
      Ok(ClientMsg::Unknown) => tracing::debug!(id, "jam: unknown message ignored"),
      Ok(ClientMsg::Cmd { id: command, op }) if op.starts_track() && !starts.allow(now) => {
        let rejected = HostMsg::Rejected {
          id: command,
          reason: RejectReason::Rate,
        };
        if !protocol::encode(&rejected).is_ok_and(|body| outbox.try_send(body).is_ok()) {
          break;
        }
      }
      Ok(message) => {
        if inner.send(Inner::Msg(id, message)).is_err() {
          return;
        }
      }
      Err(DecodeError::Version(_)) => {
        if let Ok(body) = protocol::encode(&HostMsg::Refused {
          reason: Refusal::Version,
        }) {
          let _ = outbox.try_send(body);
        }
        break;
      }
      Err(DecodeError::Json(err)) => {
        tracing::debug!(id, %err, "jam: invalid frame");
        break;
      }
    }
  }
  let _ = inner.send(Inner::Gone(id));
}

impl Host {
  fn participants(&self) -> Vec<Participant> {
    let mut list = vec![Participant {
      id: 0,
      name: self.name.clone(),
      host: true,
      blind: true,
    }];
    let mut guests: Vec<_> = self.guests.iter().collect();
    guests.sort_by_key(|(id, _)| **id);
    list.extend(guests.into_iter().map(|(id, guest)| Participant {
      id: *id,
      name: guest.name.clone(),
      host: false,
      blind: guest.blind,
    }));
    list
  }

  fn on_inner(&mut self, message: Inner) {
    match message {
      Inner::Admit(admission) => self.admit(*admission),
      Inner::Msg(from, message) => self.on_message(from, message),
      Inner::Gone(id) => self.remove_guest(id),
    }
  }

  fn on_message(&mut self, from: u32, message: ClientMsg) {
    if !self.guests.contains_key(&from) {
      return;
    }
    match message {
      ClientMsg::Cmd { id, op } => {
        let _ = self.events.send(JamEvent::GuestOp { from, id, op });
      }
      ClientMsg::Report { uid, .. } => {
        let _ = self.events.send(JamEvent::GuestReport { from, uid });
      }
      ClientMsg::Answer { n, choice, ms } => {
        let _ = self.events.send(JamEvent::GuestAnswer {
          from,
          n,
          choice,
          ms,
        });
      }
      ClientMsg::Bye => self.remove_guest(from),
      ClientMsg::Hello { .. } | ClientMsg::Ping { .. } | ClientMsg::Unknown => {}
    }
  }

  fn admit(&mut self, admission: Admission) {
    let Admission {
      mut reader,
      writer,
      peer,
      identity,
      name,
      blind,
    } = admission;
    let refusal = if self.kicked.contains(&identity) {
      Some(Refusal::Kicked)
    } else {
      (self.guests.len() + 1 >= self.cfg.max_participants).then_some(Refusal::Full)
    };
    if let Some(reason) = refusal {
      let (mut writer, timeout) = (writer, self.cfg.handshake_timeout);
      let kept = self.cfg.kick_grace;
      tokio::spawn(async move {
        refuse(&mut writer, reason, PROTOCOL_VERSION, timeout).await;
        // Closing at once could drop what is still on its way: the excluded would only see the link lost, and try
        // again.
        if reason == Refusal::Kicked {
          let _ =
            tokio::time::timeout(kept, tokio::io::copy(&mut reader, &mut tokio::io::sink())).await;
        }
      });
      return;
    }
    let (outbox, receiver) = mpsc::channel(self.cfg.guest_channel);
    let writer = tokio::spawn(write_loop(writer, receiver));
    let id = self.next_id;
    self.next_id += 1;
    let name = protocol::unique_name(
      &name,
      self
        .guests
        .values()
        .map(|guest| guest.name.as_str())
        .chain(std::iter::once(self.name.as_str()))
        .collect::<Vec<_>>()
        .into_iter(),
    );
    tracing::debug!(%peer, id, "jam: guest admitted");
    let reader = AbortOnDrop(tokio::spawn(guest_reader(
      id,
      reader,
      outbox.clone(),
      self.inner.clone(),
      self.cfg.clone(),
      self.epoch,
    )));
    self.ever_guest = true;
    self.alone_since = None;
    self.guests.insert(
      id,
      Guest {
        blind,
        name: name.clone(),
        identity,
        outbox,
        writer,
        _reader: reader,
      },
    );
    let participants = self.participants();
    let welcome = HostMsg::Welcome {
      you: id,
      host_ms: millis_since(self.epoch, Instant::now()),
      participants: participants.clone(),
      queue: self.queue.clone(),
      playback: self.playback.clone(),
    };
    self.send_to(id, &welcome);
    // A game under way: its extract, and its answer if already revealed.
    for message in self.blind.clone() {
      self.send_to(id, &HostMsg::Blind(message));
    }
    self.announce(
      Some(id),
      participants,
      Notice {
        kind: NoticeKind::Joined,
        by: id,
        name,
        title: None,
        count: None,
      },
    );
  }

  /// Closing deadline of the host left alone.
  fn alone_deadline(&self) -> Option<Instant> {
    self.alone_since.map(|at| at + self.cfg.alone_grace)
  }

  fn remove_guest(&mut self, id: u32) {
    let Some(guest) = self.guests.remove(&id) else {
      return;
    };
    tracing::debug!(id, "jam: guest left");
    if self.guests.is_empty() && self.ever_guest && self.alone_since.is_none() {
      self.alone_since = Some(Instant::now());
    }
    // A peer that no longer reads would block the write: we cancel it, which releases the stream and closes the connection.
    guest.writer.abort();
    self.announce_left(id, guest.name);
  }

  /// Removes a guest for the rest of the jam. The others are told as of a departure: an older Riff would not read
  /// another kind of notice.
  fn kick(&mut self, id: u32) {
    let Some(guest) = self.guests.remove(&id) else {
      return;
    };
    tracing::debug!(id, "jam: guest excluded");
    // Removing the last guest is not being left alone: the jam waits for others, as a new one does.
    if self.guests.is_empty() {
      self.ever_guest = false;
    }
    self.kicked.insert(guest.identity);
    let farewell = HostMsg::Refused {
      reason: Refusal::Kicked,
    };
    if let Some(body) = self.encode(&farewell) {
      let _ = guest.outbox.try_send(body);
    }
    // Not waited for. The reader stays meanwhile, its messages ignored: dropped now, it could close the link before
    // the farewell left.
    let (writer, reader, grace) = (guest.writer, guest._reader, self.cfg.kick_grace);
    tokio::spawn(async move {
      tokio::time::sleep(grace).await;
      writer.abort();
      drop(reader);
    });
    self.announce_left(id, guest.name);
  }

  fn announce_left(&mut self, id: u32, name: String) {
    let participants = self.participants();
    self.announce(
      None,
      participants,
      Notice {
        kind: NoticeKind::Left,
        by: id,
        name,
        title: None,
        count: None,
      },
    );
  }

  /// Arrival or departure: list and notice to the guests (except `except`, already informed by `welcome`) and to
  /// the application.
  fn announce(&mut self, except: Option<u32>, participants: Vec<Participant>, notice: Notice) {
    self.broadcast_except(
      except,
      &HostMsg::Participants {
        list: participants.clone(),
      },
    );
    self.broadcast_except(except, &HostMsg::Notice(notice.clone()));
    let _ = self.events.send(JamEvent::Participants(participants));
    let _ = self.events.send(JamEvent::Notice(notice));
  }

  fn on_out(&mut self, out: JamOut) {
    match out {
      JamOut::Queue(queue) => {
        self.queue = queue.clone();
        self.pending.queue = Some(queue);
        self.flush();
      }
      JamOut::Playback { mut state, at } => {
        state.at_ms = millis_since(self.epoch, at);
        self.playback = (*state).clone();
        self.pending.playback = Some(*state);
        self.flush();
      }
      JamOut::Notice(notice) => {
        if self.notices.allow(Instant::now()) {
          self.broadcast(&HostMsg::Notice(notice));
        } else {
          tracing::debug!("jam: notice over the budget dropped");
        }
      }
      JamOut::Reject { to, id, reason } => {
        self.send_to(to, &HostMsg::Rejected { id, reason });
      }
      JamOut::Kick(id) => self.kick(id),
      JamOut::Blind(message) => {
        // A state of the extract before, still waiting for its window, would reach the guests after this and
        // bring them back to it. A newer one follows.
        if matches!(message, BlindWire::Round { .. } | BlindWire::End { .. })
          && self
            .pending
            .playback
            .as_ref()
            .and_then(|state| state.current.as_ref())
            .is_some_and(|current| current.blind.is_some())
        {
          self.pending.playback = None;
        }
        match &message {
          BlindWire::Round { .. } => self.blind = vec![message.clone()],
          BlindWire::Reveal { .. } => {
            self.blind.truncate(1);
            self.blind.push(message.clone());
          }
          BlindWire::End { .. } => self.blind.clear(),
          BlindWire::Answered { .. } | BlindWire::Unknown => {}
        }
        self.broadcast(&HostMsg::Blind(message));
      }
      JamOut::Command { .. } | JamOut::Report { .. } | JamOut::Answer { .. } | JamOut::Stop => {}
    }
  }

  /// Broadcasts the pending states whose window has elapsed; the queue goes before the playback state.
  fn flush(&mut self) {
    let now = Instant::now();
    if self
      .pending
      .queue_sent
      .is_none_or(|at| now >= at + queue_window(self.pending.queue_bytes))
      && let Some(queue) = self.pending.queue.take()
    {
      self.pending.queue_sent = Some(now);
      if let Some(body) = self.encode(&HostMsg::Queue(queue)) {
        self.pending.queue_bytes = body.len();
        self.broadcast_body(None, &body);
      }
    }
    if self
      .pending
      .playback_sent
      .is_none_or(|at| now >= at + PLAYBACK_WINDOW)
      && let Some(state) = self.pending.playback.take()
    {
      self.pending.playback_sent = Some(now);
      self.broadcast(&HostMsg::Playback(state));
    }
  }

  /// Encodes once, then clones to each guest; a guest whose queue is full is cut off.
  fn broadcast(&mut self, message: &HostMsg) {
    self.broadcast_except(None, message);
  }

  fn broadcast_except(&mut self, except: Option<u32>, message: &HostMsg) {
    if let Some(body) = self.encode(message) {
      self.broadcast_body(except, &body);
    }
  }

  fn broadcast_body(&mut self, except: Option<u32>, body: &Arc<[u8]>) {
    let dead: Vec<u32> = self
      .guests
      .iter()
      .filter(|(id, _)| Some(**id) != except)
      .filter(|(_, guest)| guest.outbox.try_send(Arc::clone(body)).is_err())
      .map(|(id, _)| *id)
      .collect();
    for id in dead {
      self.remove_guest(id);
    }
  }

  fn send_to(&mut self, id: u32, message: &HostMsg) {
    let Some(body) = self.encode(message) else {
      return;
    };
    let failed = self
      .guests
      .get(&id)
      .is_some_and(|guest| guest.outbox.try_send(body).is_err());
    if failed {
      self.remove_guest(id);
    }
  }

  fn encode(&self, message: &HostMsg) -> Option<Arc<[u8]>> {
    match protocol::encode(message) {
      Ok(body) if body.len() <= MAX_FRAME => Some(body),
      Ok(body) => {
        tracing::warn!(
          len = body.len(),
          "jam: message over the frame limit dropped"
        );
        None
      }
      Err(err) => {
        tracing::warn!(%err, "jam: message not encodable");
        None
      }
    }
  }

  /// End of the jam: `end` to all, then bounded wait for the queues to be written.
  async fn shutdown(&mut self) {
    if let Some(queue) = self.pending.queue.take() {
      self.broadcast(&HostMsg::Queue(queue));
    }
    if let Some(state) = self.pending.playback.take() {
      self.broadcast(&HostMsg::Playback(state));
    }
    self.broadcast(&HostMsg::End {
      reason: EndReason::Ended,
    });
    let writers: Vec<JoinHandle<()>> = self.guests.drain().map(|(_, guest)| guest.writer).collect();
    let drained = async {
      for writer in writers {
        let _ = writer.await;
      }
    };
    if tokio::time::timeout(self.cfg.close_timeout, drained)
      .await
      .is_err()
    {
      tracing::debug!("jam: guest writers did not drain in time");
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_long_queue_is_broadcast_less_often() {
    assert_eq!(queue_window(0), QUEUE_WINDOW);
    assert_eq!(queue_window(100_000), QUEUE_WINDOW);
    assert_eq!(queue_window(MAX_FRAME), Duration::from_secs(2));
  }

  /// A peer that never reads: without a delay, it kept one of the `MAX_PENDING` places, or the task of a refused guest.
  #[tokio::test]
  async fn a_refused_peer_that_never_reads_is_dropped() {
    let (host, _peer) = tokio::io::duplex(8);
    let mut writer: Writer = Box::new(host);
    let refusal = refuse(
      &mut writer,
      Refusal::Full,
      PROTOCOL_VERSION,
      Duration::from_millis(50),
    );
    tokio::time::timeout(Duration::from_secs(2), refusal)
      .await
      .expect("the refusal gives up");
  }
}
