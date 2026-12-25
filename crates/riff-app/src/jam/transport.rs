//! Jam transport interface: a bidirectional, reliable and ordered stream, per participant.
use super::code::{self, JamCode};
use std::fmt;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;

pub const ROOM_LEN: usize = 16;

/// Room token: 128 random bits. Never written to a log.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Room(pub [u8; ROOM_LEN]);

impl fmt::Debug for Room {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("Room(..)")
  }
}

impl Room {
  /// # Errors
  /// System random generator failure.
  pub fn random() -> Result<Self, getrandom::Error> {
    let mut bytes = [0u8; ROOM_LEN];
    getrandom::fill(&mut bytes)?;
    Ok(Self(bytes))
  }

  /// 32 lowercase hexadecimal characters.
  #[must_use]
  pub fn to_hex(&self) -> String {
    use std::fmt::Write;
    self
      .0
      .iter()
      .fold(String::with_capacity(2 * ROOM_LEN), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
      })
  }

  /// Exactly 32 lowercase hexadecimal characters.
  #[must_use]
  pub fn from_hex(hex: &str) -> Option<Self> {
    if hex.len() != 2 * ROOM_LEN || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
      return None;
    }
    let nibble = |digit: u8| char::from(digit).to_digit(16);
    let digits = hex.as_bytes();
    let mut bytes = [0u8; ROOM_LEN];
    for (index, byte) in bytes.iter_mut().enumerate() {
      let high = nibble(digits[2 * index])?;
      let low = nibble(digits[2 * index + 1])?;
      *byte = u8::try_from((high << 4) | low).ok()?;
    }
    Some(Self(bytes))
  }

  /// Constant-time comparison.
  #[must_use]
  pub fn ct_eq(&self, other: &Self) -> bool {
    self
      .0
      .iter()
      .zip(&other.0)
      .fold(0u8, |acc, (a, b)| acc | (a ^ b))
      == 0
  }
}

/// Bidirectional stream to a peer.
pub struct Link {
  pub reader: Box<dyn AsyncRead + Send + Unpin>,
  pub writer: Box<dyn AsyncWrite + Send + Unpin>,
  /// Log label: short identifier of the peer, never an IP address.
  pub peer: String,
  /// Whole identity of the peer, as the transport authenticated it: what an exclusion names. Never logged.
  pub identity: String,
}

impl fmt::Debug for Link {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("Link")
      .field("peer", &self.peer)
      .finish_non_exhaustive()
  }
}

/// Security guaranteed by the channel. A `Plain` transport requires HMAC authentication before any use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
  Confidential,
  Plain,
}

#[derive(Debug, thiserror::Error)]
pub enum TransportError {
  #[error("invalid ticket")]
  InvalidTicket,
  /// Short code without a valid rendezvous packet: jam over, wrong or stale code.
  #[error("code not found")]
  NotFound,
  /// Rendezvous packet too old: jam over, or guest clock diverging from the host's.
  #[error("code expired")]
  Stale,
  #[error("unreachable")]
  Unreachable,
  #[error("closed")]
  Closed,
  #[error("{0}")]
  Other(String),
}

#[derive(Debug, Clone)]
pub enum Transport {
  Iroh(super::iroh::IrohConfig),
  #[cfg(test)]
  Memory(super::memory::Hub),
}

#[derive(Debug)]
enum ListenerKind {
  Iroh(super::iroh::IrohListener),
  #[cfg(test)]
  Memory(super::memory::MemoryListener),
}

#[derive(Debug)]
pub struct Listener {
  ticket: String,
  kind: ListenerKind,
}

impl Listener {
  /// Copyable invite code: short code (`K7Q-M2X`), or old long code if the rendezvous is unavailable.
  #[must_use]
  pub fn ticket(&self) -> &str {
    &self.ticket
  }

  /// Next incoming connection; `None` when the listener is closed.
  pub async fn accept(&mut self) -> Option<Result<Link, TransportError>> {
    match self.kind {
      ListenerKind::Iroh(ref mut listener) => listener.accept().await,
      #[cfg(test)]
      ListenerKind::Memory(ref mut listener) => listener.accept().await,
    }
  }

  /// False if the host did not reach a relay in time: the invite code only carries direct addresses.
  #[must_use]
  pub const fn relay_reached(&self) -> bool {
    match self.kind {
      ListenerKind::Iroh(ref listener) => listener.relay_reached(),
      #[cfg(test)]
      ListenerKind::Memory(_) => true,
    }
  }

  /// Follows code changes: the host changes it when a third party publishes on its rendezvous key.
  #[must_use]
  pub fn codes(&self) -> CodeWatch {
    match self.kind {
      ListenerKind::Iroh(ref listener) => CodeWatch(listener.codes()),
      #[cfg(test)]
      ListenerKind::Memory(_) => CodeWatch(None),
    }
  }

  /// Closes the listener and all connections.
  pub async fn close(self) {
    match self.kind {
      ListenerKind::Iroh(listener) => listener.close().await,
      #[cfg(test)]
      ListenerKind::Memory(listener) => listener.close(),
    }
  }
}

/// Invite code changes of a host.
#[derive(Debug)]
pub struct CodeWatch(Option<watch::Receiver<String>>);

impl CodeWatch {
  /// Next code; never completes if the code does not change.
  pub async fn changed(&mut self) -> String {
    if let Some(receiver) = self.0.as_mut()
      && receiver.changed().await.is_ok()
    {
      return receiver.borrow_and_update().clone();
    }
    std::future::pending().await
  }
}

#[derive(Debug, Clone)]
enum Address {
  Iroh(iroh::EndpointAddr),
  #[cfg(test)]
  Memory(u64),
}

/// Destination of a guest, read from an invite code.
#[derive(Debug, Clone)]
pub struct Target {
  pub room: Room,
  address: Address,
}

impl Target {
  /// Same host key: only the addresses may differ.
  #[must_use]
  pub fn same_host(&self, other: &Self) -> bool {
    match (&self.address, &other.address) {
      (Address::Iroh(a), Address::Iroh(b)) => a.id == b.id,
      #[cfg(test)]
      (Address::Memory(a), Address::Memory(b)) => a == b,
      #[cfg(test)]
      _ => false,
    }
  }
}

/// Guest input recognized, before any resolution.
#[derive(Debug, Clone)]
pub enum Lookup {
  /// Old invite code: the address is already in it.
  Direct(Target),
  /// Short code: the address is read from the rendezvous relay.
  Code(JamCode),
}

#[derive(Debug)]
enum DialerKind {
  Iroh(super::iroh::IrohDialer),
  #[cfg(test)]
  Memory(super::memory::Hub),
}

/// Starting point of a guest's connections, kept between two attempts.
#[derive(Debug)]
pub struct Dialer {
  kind: DialerKind,
}

impl Dialer {
  /// # Errors
  /// Peer unreachable, or transport closed.
  pub async fn connect(&self, target: &Target) -> Result<Link, TransportError> {
    match (&self.kind, &target.address) {
      (DialerKind::Iroh(dialer), Address::Iroh(addr)) => dialer.connect(addr).await,
      #[cfg(test)]
      (DialerKind::Memory(hub), Address::Memory(listener)) => hub.connect(*listener).await,
      #[cfg(test)]
      _ => Err(TransportError::InvalidTicket),
    }
  }

  /// Target of the input; a short code goes through the rendezvous relay.
  ///
  /// # Errors
  /// [`TransportError::NotFound`]: unknown code or jam over. [`TransportError::Stale`]: stale packet.
  /// [`TransportError::Unreachable`]: rendezvous relay
  /// unreachable.
  pub async fn resolve(&self, lookup: &Lookup) -> Result<Target, TransportError> {
    match (lookup, &self.kind) {
      (Lookup::Direct(target), _) => Ok(target.clone()),
      (Lookup::Code(code), DialerKind::Iroh(dialer)) => {
        let (room, addr) = dialer.resolve(code).await?;
        Ok(Target {
          room,
          address: Address::Iroh(addr),
        })
      }
      #[cfg(test)]
      (Lookup::Code(_), DialerKind::Memory(_)) => Err(TransportError::InvalidTicket),
    }
  }

  pub async fn close(self) {
    match self.kind {
      DialerKind::Iroh(dialer) => dialer.close().await,
      #[cfg(test)]
      DialerKind::Memory(_) => {}
    }
  }
}

impl Transport {
  /// # Errors
  /// The transport cannot open the listener.
  pub async fn listen(&self, room: Room) -> Result<Listener, TransportError> {
    match *self {
      Self::Iroh(ref config) => {
        let listener = super::iroh::IrohListener::bind(config, room).await?;
        Ok(Listener {
          ticket: listener.ticket().to_string(),
          kind: ListenerKind::Iroh(listener),
        })
      }
      #[cfg(test)]
      Self::Memory(ref hub) => {
        let (ticket, listener) = hub.listen(room);
        Ok(Listener {
          ticket,
          kind: ListenerKind::Memory(listener),
        })
      }
    }
  }

  /// Recognizes a guest's input: old invite code or short code (tolerant input).
  ///
  /// # Errors
  /// [`TransportError::InvalidTicket`] if the input is not a code of this transport.
  pub fn classify(&self, input: &str) -> Result<Lookup, TransportError> {
    match *self {
      Self::Iroh(_) => {
        if code::is_legacy(input) {
          self
            .parse(&input.trim().to_ascii_lowercase())
            .map(Lookup::Direct)
        } else {
          JamCode::parse(input)
            .map(Lookup::Code)
            .ok_or(TransportError::InvalidTicket)
        }
      }
      #[cfg(test)]
      Self::Memory(_) => self.parse(input).map(Lookup::Direct),
    }
  }

  /// Target of an invite code that already carries the address (old code, or in-memory transport).
  ///
  /// # Errors
  /// [`TransportError::InvalidTicket`] if the code is not that of this transport.
  pub fn parse(&self, ticket: &str) -> Result<Target, TransportError> {
    match *self {
      Self::Iroh(_) => {
        let (room, addr) = super::iroh::parse_ticket(ticket)?;
        Ok(Target {
          room,
          address: Address::Iroh(addr),
        })
      }
      #[cfg(test)]
      Self::Memory(_) => {
        let (listener, room) = super::memory::parse_ticket(ticket)?;
        Ok(Target {
          room,
          address: Address::Memory(listener),
        })
      }
    }
  }

  /// # Errors
  /// The transport cannot prepare outgoing connections.
  pub async fn dialer(&self) -> Result<Dialer, TransportError> {
    match *self {
      Self::Iroh(ref config) => Ok(Dialer {
        kind: DialerKind::Iroh(super::iroh::IrohDialer::bind(config).await?),
      }),
      #[cfg(test)]
      Self::Memory(ref hub) => Ok(Dialer {
        kind: DialerKind::Memory(hub.dialer()),
      }),
    }
  }

  /// Security guaranteed by the channel.
  #[must_use]
  pub const fn security(&self) -> Security {
    match *self {
      Self::Iroh(_) => Security::Confidential,
      #[cfg(test)]
      Self::Memory(_) => Security::Confidential,
    }
  }
}
