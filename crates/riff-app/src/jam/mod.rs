//! Jam: shared listening. This module carries the protocol, the network sessions and the synchronization; it does not
//! know the player nor the interface (see `docs/specs/21-jam.md`).

pub mod app;
#[cfg(test)]
mod app_tests;
pub mod client;
pub mod code;
pub mod host;
pub mod iroh;
pub mod link;
#[cfg(test)]
pub mod memory;
pub mod protocol;
pub mod rendezvous;
pub mod state;
pub mod sync;
#[cfg(test)]
mod tests;
pub mod transport;

use iced::futures::StreamExt;
use iced::futures::stream::{self, BoxStream};
use protocol::{Notice, Op, Participant, PlaybackState, QueueState, Refusal, RejectReason};
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use transport::Transport;

pub use client::ClientConfig;
pub use host::HostConfig;

/// Application messages for the jam.
#[derive(Debug, Clone)]
pub enum JamMessage {
  /// Network event, with the generation of the session that produced it.
  Event(u64, Box<JamEvent>),
  /// The network task of this generation is finished. The cause comes from the task itself: the event
  /// `Ended` of the subscription channel arrives later, when the generation is already removed.
  TaskEnded(u64, EndCause),
  Heartbeat,
  TogglePanel,
  Start,
  CodeInput(String),
  NameInput(String),
  Paste,
  Pasted(Option<String>),
  Join,
  /// An invite link was opened.
  Invited(code::JamCode),
  /// "Join" of the question the link asked: the only way it connects.
  AcceptInvite(code::JamCode),
  CopyCode,
  /// Host: the web page of the invitation.
  CopyLink,
  /// Host: the Join the Jam button of the Discord activity.
  DiscordButton(bool),
  /// Host: "Remove" of a guest, once confirmed.
  Kick(u32),
  /// Guest.
  Leave,
  /// Host.
  End,
}

/// URL settings that do not parse.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InvalidUrls {
  pub relay: bool,
  pub rendezvous: bool,
}

/// Real transport. An invalid relay gives the default ones. An invalid rendezvous URL cuts the rendezvous
/// (the host keeps the long code, the guest has no short code): it never falls back to n0's server, which
/// would see the IP and the times of someone who chose another one. `InvalidUrls` reports it.
#[must_use]
pub fn transport(relay: Option<&str>, rendezvous: Option<&str>) -> (Transport, InvalidUrls) {
  let parsed = relay.map(str::parse::<::iroh::RelayUrl>);
  let rendezvous = rendezvous.map(|url| {
    url::Url::parse(url)
      .ok()
      .filter(|url| matches!(url.scheme(), "http" | "https"))
  });
  let invalid = InvalidUrls {
    relay: matches!(parsed, Some(Err(_))),
    rendezvous: matches!(rendezvous, Some(None)),
  };
  let relay = parsed.and_then(Result::ok);
  let mut config = iroh::IrohConfig::new(relay, rendezvous.flatten());
  config.no_rendezvous = invalid.rendezvous;
  (Transport::Iroh(config), invalid)
}

/// Host included.
pub const MAX_PARTICIPANTS: usize = 8;
/// Simultaneous handshakes.
pub const MAX_PENDING: usize = 4;
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_QUEUE: usize = 500;
pub const MAX_TRACKS_PER_OP: usize = 200;
pub const MAX_NAME_CHARS: usize = 32;
/// Track, artist, album, query.
pub const MAX_TEXT_CHARS: usize = 200;
/// `url`, `thumbnail`, `cover`.
pub const MAX_URL_CHARS: usize = 1024;
pub const MAX_ID_CHARS: usize = 256;
/// Frames per second accepted from a guest.
pub const MAX_FRAMES_PER_SEC: u32 = 50;
/// Bytes per second accepted from a guest: two of the largest frames.
pub const MAX_BYTES_PER_SEC: u32 = 2 << 20;
/// Commands per second of a guest that start another track: each one asks the services for a stream.
pub const MAX_STARTS_PER_SEC: u32 = 5;
/// The queue is broadcast at most at this rate to each guest: a long one waits more than [`QUEUE_WINDOW`].
pub const QUEUE_BYTES_PER_SEC: usize = 512 * 1024;
/// Frames per second accepted from the host: above the maximum rate it produces (batched states,
/// bounded notices, pongs), so that a host that runs away does not cut off the guests.
pub const MAX_HOST_FRAMES_PER_SEC: u32 = 200;
/// Batching window of `Playback`: only the last state is broadcast.
pub const PLAYBACK_WINDOW: Duration = Duration::from_millis(50);
/// Batching window of `Queue`, whose frames are heavy.
pub const QUEUE_WINDOW: Duration = Duration::from_millis(250);
/// Notices per second broadcast by the host, beyond that dropped.
pub const MAX_NOTICES_PER_SEC: u32 = 5;
pub const PING_EVERY: Duration = Duration::from_secs(5);
/// Pings at admission, to measure the clock quickly.
pub const PING_BURST: [Duration; 3] = [
  Duration::ZERO,
  Duration::from_millis(250),
  Duration::from_millis(500),
];
pub const PEER_SILENCE: Duration = Duration::from_secs(20);
pub const RECONNECT_DELAYS: [Duration; 3] = [
  Duration::from_secs(1),
  Duration::from_secs(3),
  Duration::from_secs(6),
];
pub const HEARTBEAT: Duration = Duration::from_secs(5);
pub const SEEK_THRESHOLD: Duration = Duration::from_millis(1500);
pub const CORRECTION_COOLDOWN: Duration = Duration::from_secs(4);
/// Frames pending per guest.
pub const GUEST_CHANNEL: usize = 64;
/// Timeout granted to closing a listener or a link.
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Time a host leaves to tell an excluded guest.
pub const KICK_GRACE: Duration = Duration::from_secs(2);
/// Wait before closing a link whose room is wrong.
pub const REFUSE_DELAY: Duration = Duration::from_secs(1);
/// Wait for the host left alone (after at least one guest) before closing the jam: covers the reconnection of a
/// guest (1 + 3 + 6 s of delays plus the setup).
pub const ALONE_GRACE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
  Host,
  Guest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndCause {
  Stopped,
  HostEnded,
  /// Host: it had at least one guest and has none since `ALONE_GRACE`.
  Alone,
  Lost,
  Refused(Refusal),
  InvalidTicket,
  /// Short code without a valid rendezvous packet: false, stale, or jam over.
  CodeNotFound,
  /// Rendezvous packet too old: jam over for more than 3 min, or clock diverging from the host's.
  CodeStale,
  Transport(String),
}

/// Network to application.
#[derive(Debug, Clone, PartialEq)]
pub enum JamEvent {
  /// Host ready.
  Hosting {
    ticket: String,
  },
  /// Host: relay not reached in time.
  RelayUnreachable,
  /// Host: a third party published on the rendezvous key, the code changed.
  CodeChanged {
    ticket: String,
  },
  /// Guest admitted, and readmitted after a reconnection.
  Joined {
    you: u32,
    participants: Vec<Participant>,
    queue: QueueState,
    playback: PlaybackState,
    anchor: Instant,
  },
  Participants(Vec<Participant>),
  /// Host: command from a guest. `id` is the command's, for the refusal.
  GuestOp {
    from: u32,
    id: u64,
    op: Op,
  },
  /// Host: answer of a guest to a blind test.
  GuestAnswer {
    from: u32,
    n: u32,
    choice: u32,
    ms: u64,
  },
  /// Guest: the blind test the host leads.
  Blind(protocol::BlindWire),
  /// Host: resolution failure on a guest.
  GuestReport {
    from: u32,
    uid: u64,
  },
  /// Guest.
  Queue(QueueState),
  /// Guest. `anchor`: local instant matching `at_ms`.
  Playback {
    state: PlaybackState,
    anchor: Instant,
  },
  Notice(Notice),
  /// Guest.
  Rejected {
    id: u64,
    reason: RejectReason,
  },
  /// Guest: attempt number, from 1 to 3.
  Reconnecting {
    attempt: u8,
  },
  Ended(EndCause),
}

/// Application to network.
#[derive(Debug, Clone, PartialEq)]
pub enum JamOut {
  /// Host: broadcasts and keeps in cache for `welcome`.
  Queue(QueueState),
  /// Host: `at_ms` is computed by the task from `at`.
  Playback {
    state: Box<PlaybackState>,
    at: Instant,
  },
  /// Host: broadcasts.
  Notice(Notice),
  /// Host: removes this guest for the rest of the jam.
  Kick(u32),
  /// Host.
  Reject {
    to: u32,
    id: u64,
    reason: RejectReason,
  },
  /// Guest.
  Command { id: u64, op: Op },
  /// Guest.
  Report { uid: u64 },
  /// Guest: answer to a blind test.
  Answer { n: u32, choice: u32, ms: u64 },
  /// Host: broadcasts, and keeps for who arrives during the game.
  Blind(protocol::BlindWire),
  /// Both: clean end.
  Stop,
}

/// Event inbox, taken over only once by the subscription.
#[derive(Debug, Clone)]
pub struct JamInbox {
  pub generation: u64,
  receiver: Arc<Mutex<Option<mpsc::UnboundedReceiver<JamEvent>>>>,
}

impl JamInbox {
  fn new(generation: u64, receiver: mpsc::UnboundedReceiver<JamEvent>) -> Self {
    Self {
      generation,
      receiver: Arc::new(Mutex::new(Some(receiver))),
    }
  }

  /// Receiver, only once; then `None`.
  #[must_use]
  pub fn take(&self) -> Option<mpsc::UnboundedReceiver<JamEvent>> {
    self
      .receiver
      .lock()
      .ok()
      .and_then(|mut receiver| receiver.take())
  }

  /// Events with their generation; empty if the inbox was already taken over.
  pub fn events(&self) -> BoxStream<'static, (u64, JamEvent)> {
    let generation = self.generation;
    match self.take() {
      Some(receiver) => stream::unfold(receiver, move |mut receiver| async move {
        receiver
          .recv()
          .await
          .map(|event| ((generation, event), receiver))
      })
      .boxed(),
      None => stream::empty().boxed(),
    }
  }
}

impl Hash for JamInbox {
  fn hash<H: Hasher>(&self, state: &mut H) {
    Arc::as_ptr(&self.receiver).hash(state);
  }
}

/// Subscription to the jam events; `wrap` builds the application message.
pub fn subscription<M: Send + 'static>(
  inbox: JamInbox,
  wrap: fn(u64, JamEvent) -> M,
) -> iced::Subscription<M> {
  iced::Subscription::run_with((inbox, wrap), |(inbox, wrap)| {
    let wrap = *wrap;
    inbox
      .events()
      .map(move |(generation, event)| wrap(generation, event))
      .boxed()
  })
}

/// Link from the application to a session.
#[derive(Debug, Clone)]
pub struct JamLink {
  pub commands: mpsc::UnboundedSender<JamOut>,
  pub inbox: JamInbox,
}

type Channels = (
  JamLink,
  mpsc::UnboundedSender<JamEvent>,
  mpsc::UnboundedReceiver<JamOut>,
);

fn channels(generation: u64) -> Channels {
  let (event_tx, event_rx) = mpsc::unbounded_channel();
  let (command_tx, command_rx) = mpsc::unbounded_channel();
  (
    JamLink {
      commands: command_tx,
      inbox: JamInbox::new(generation, event_rx),
    },
    event_tx,
    command_rx,
  )
}

/// Host session: nothing runs before the returned task is executed.
pub fn start_host(
  transport: Transport,
  name: String,
  generation: u64,
) -> (JamLink, impl Future<Output = EndCause> + Send + 'static) {
  start_host_with(transport, name, generation, HostConfig::default())
}

pub fn start_host_with(
  transport: Transport,
  name: String,
  generation: u64,
  config: HostConfig,
) -> (JamLink, impl Future<Output = EndCause> + Send + 'static) {
  let (link, events, commands) = channels(generation);
  (link, host::run(transport, name, config, events, commands))
}

/// Guest session: nothing runs before the returned task is executed.
pub fn start_guest(
  transport: Transport,
  ticket: String,
  name: String,
  generation: u64,
) -> (JamLink, impl Future<Output = EndCause> + Send + 'static) {
  start_guest_with(transport, ticket, name, generation, ClientConfig::default())
}

pub fn start_guest_with(
  transport: Transport,
  ticket: String,
  name: String,
  generation: u64,
  config: ClientConfig,
) -> (JamLink, impl Future<Output = EndCause> + Send + 'static) {
  let (link, events, commands) = channels(generation);
  (
    link,
    client::run(transport, ticket, name, config, events, commands),
  )
}

/// Task cancelled when its handle is dropped.
#[derive(Debug)]
pub(crate) struct AbortOnDrop(pub tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
  fn drop(&mut self) {
    self.0.abort();
  }
}

/// Milliseconds elapsed between `epoch` and `now`.
pub(crate) fn millis_since(epoch: Instant, now: Instant) -> u64 {
  u64::try_from(now.saturating_duration_since(epoch).as_millis()).unwrap_or(u64::MAX)
}
