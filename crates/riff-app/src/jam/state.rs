//! Jam state on the `App` side: parallel queue, participants, host counters, guest mirror.

use super::code::JamCode;
use super::protocol::{Participant, PlaybackState, SharedSound};
use super::{Role, protocol};
use crate::audio_prefs::Sound;
use crate::player::PlayerState;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
  Starting,
  Live,
  /// Attempt number, from 1 to 3.
  Reconnecting(u8),
}

/// Who added a queue entry; `player.queue[i]` matches `entries[i]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryMeta {
  pub uid: u64,
  pub by: u32,
  pub by_name: String,
}

/// Last playback state broadcast by the host, without the position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sent {
  pub uid: Option<u64>,
  pub start: u64,
  pub seek: u64,
  pub playing: bool,
  pub shuffle: bool,
  pub repeat: bool,
  /// Counter of shared effects: a change of effects returns a new position anchor.
  pub sv: u64,
}

/// Last host state received by the guest, with the local instant of `at_ms`.
#[derive(Debug, Clone)]
pub struct HostView {
  pub state: PlaybackState,
  pub anchor: Instant,
}

/// Guest's player before the jam, returned on exit.
#[derive(Debug, Clone)]
pub struct Saved {
  pub player: PlayerState,
}

#[derive(Debug, Clone)]
pub struct JamState {
  pub role: Role,
  pub phase: Phase,
  pub ticket: Option<String>,
  pub me: u32,
  pub participants: Vec<Participant>,
  pub entries: Vec<EntryMeta>,
  /// The user asked to end: a task end without an event is not a loss.
  pub stopping: bool,
  // Host.
  pub next_uid: u64,
  pub qv: u64,
  pub pv: u64,
  pub start: u64,
  pub seek: u64,
  pub sent: Option<Sent>,
  /// Sequence of `uid` of the last broadcast queue.
  pub sent_queue: Option<Vec<u64>>,
  pub position_at: Option<Instant>,
  pub failures: u8,
  pub pending_fade: bool,
  /// Heartbeat: broadcasts the state even without change.
  pub force: bool,
  /// The Discord activity carries a "Join the Jam" button: off at each new jam, never saved.
  pub discord_button: bool,
  // Both.
  /// Personal sound from before the jam, captured on entry (a reconnection does not overwrite it) and returned on exit.
  /// Volume and equalizer follow the local sliders; the shared fields stay those from before the jam.
  pub personal: Option<Sound>,
  /// Jam effects. Host: the authoritative state. Guest: the last applied state.
  pub shared: Option<SharedSound>,
  // Guest.
  /// Id of the last `Sound` command sent and not yet acknowledged: received states are
  /// ignored until it comes back.
  pub sound_pending: Option<u64>,
  pub host: Option<HostView>,
  pub saved: Option<Box<Saved>>,
  pub last_correction: Option<Instant>,
  pub next_cmd: u64,
}

impl JamState {
  #[must_use]
  pub fn new(role: Role, name: &str) -> Self {
    let participants = match role {
      Role::Host => vec![Participant {
        id: 0,
        name: name.to_string(),
        host: true,
        blind: true,
      }],
      Role::Guest => Vec::new(),
    };
    Self {
      role,
      phase: Phase::Starting,
      ticket: None,
      me: 0,
      participants,
      entries: Vec::new(),
      stopping: false,
      next_uid: 1,
      qv: 0,
      pv: 0,
      start: 0,
      seek: 0,
      sent: None,
      sent_queue: None,
      position_at: None,
      failures: 0,
      pending_fade: false,
      force: false,
      discord_button: false,
      personal: None,
      shared: None,
      sound_pending: None,
      host: None,
      saved: None,
      last_correction: None,
      next_cmd: 0,
    }
  }

  #[must_use]
  pub fn is_host(&self) -> bool {
    self.role == Role::Host
  }

  #[must_use]
  pub fn is_guest(&self) -> bool {
    self.role == Role::Guest
  }

  pub const fn fresh_uid(&mut self) -> u64 {
    let uid = self.next_uid;
    self.next_uid += 1;
    uid
  }

  #[must_use]
  pub fn index_of(&self, uid: u64) -> Option<usize> {
    self.entries.iter().position(|entry| entry.uid == uid)
  }

  /// Name of participant `id`; `Guest` if it left.
  #[must_use]
  pub fn name_of(&self, id: u32) -> String {
    self
      .participants
      .iter()
      .find(|participant| participant.id == id)
      .map_or_else(
        || protocol::DEFAULT_GUEST_NAME.to_string(),
        |participant| participant.name.clone(),
      )
  }

  /// Name of the jam host.
  #[must_use]
  pub fn host_name(&self) -> String {
    self
      .participants
      .iter()
      .find(|participant| participant.host)
      .map_or_else(
        || protocol::DEFAULT_GUEST_NAME.to_string(),
        |participant| participant.name.clone(),
      )
  }

  /// Short invite code of the host: the old long one has no link.
  #[must_use]
  pub fn short_code(&self) -> Option<JamCode> {
    self.ticket.as_deref().and_then(JamCode::parse)
  }

  /// `uid` of the current track known by the host (guest).
  #[must_use]
  pub fn host_uid(&self) -> Option<u64> {
    self
      .host
      .as_ref()
      .and_then(|view| view.state.current.as_ref())
      .and_then(|current| current.uid)
  }
}
