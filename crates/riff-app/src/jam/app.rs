//! The jam as seen by `App`: commands, application on the host, mirror on the guest, broadcast.
//! No I/O: network exchanges go through `Effect::JamSend` and `JamMessage::Event`.

use super::code::{JamCode, is_legacy};
use super::link;
use super::protocol::{
  self, Current, Entry, JamSound, Notice, NoticeKind, Op, PlaybackState, QueueState, Refusal,
  RejectReason, SharedSound, WireTrack,
};
use super::state::{EntryMeta, HostView, JamState, Phase, Saved, Sent};
use super::{
  EndCause, JamEvent, JamMessage, JamOut, MAX_QUEUE, MAX_TRACKS_PER_OP, Role, SEEK_THRESHOLD, sync,
};
use crate::app::{App, Effect, Message, playback_reset};
use crate::audio_prefs::{DEFAULT_PRESET, Preset, Sound, default_presets, is_default_preset};
use crate::stream::effective_platform;
use crate::track_sort;
use crate::update::{toast_effect, toast_effect_kind};
use crate::user_data::Track;
use crate::widgets::dialog::Dialog;
use crate::widgets::toast::ToastKind;
use riff_taste::End;
use std::collections::HashSet;
use std::time::{Duration, Instant};

const BLOCKED: &str = "Not available during a Jam";
const RECONNECTING: &str = "Reconnecting to the Jam…";
const LOCAL_REFUSED: &str = "Local files can't be played in a Jam";
const LEAVE_FIRST: &str = "Leave the current Jam first";

/// Longest text kept in the code field: an old invite code has a few hundred characters.
const MAX_CODE_INPUT: usize = 1_024;

/// Code field while typing: uppercase, except for an old invite code, which stays as is. A whole invite link
/// becomes its code.
fn typed_code(input: &str) -> String {
  let input: String = input.chars().take(MAX_CODE_INPUT).collect();
  if let Some(code) = link::code_from_link(input.trim()) {
    code.display()
  } else if is_legacy(&input) || input.contains(':') {
    // `:`: a link being typed, whose path is read with its case.
    input
  } else {
    input.to_uppercase()
  }
}

/// Code field after a paste: a short code takes its displayed form (`K7Q-M2X`).
fn pasted_code(input: &str) -> String {
  match JamCode::parse(input) {
    Some(code) => code.display(),
    None => typed_code(input.trim()),
  }
}

fn millis(duration: Duration) -> u64 {
  u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl App {
  /// Translated text in which each `{key}` is replaced.
  fn jam_text(&self, key: &str, fills: &[(&str, &str)]) -> String {
    fills.iter().fold(self.i18n.t(key), |text, (name, value)| {
      text.replace(&format!("{{{name}}}"), value)
    })
  }

  fn jam_toast(&self, key: &str, fills: &[(&str, &str)]) -> Effect {
    toast_effect(&self.jam_text(key, fills))
  }

  /// Code the Discord activity invites with: the host asked for the button, and the code has a link.
  #[must_use]
  pub fn jam_discord_code(&self) -> Option<JamCode> {
    self
      .jam
      .as_ref()
      .filter(|jam| jam.discord_button)
      .and_then(|jam| jam.short_code())
  }

  #[must_use]
  pub fn jam_is_guest(&self) -> bool {
    self.jam.as_ref().is_some_and(|jam| jam.is_guest())
  }

  #[must_use]
  pub fn jam_is_host(&self) -> bool {
    self.jam.as_ref().is_some_and(|jam| jam.is_host())
  }

  /// The 5 s heartbeat only runs for a host playing in front of at least one guest.
  #[must_use]
  pub fn jam_heartbeat_needed(&self) -> bool {
    self.playback.is_playing
      && self
        .jam
        .as_ref()
        .is_some_and(|jam| jam.is_host() && jam.phase == Phase::Live && jam.participants.len() >= 2)
  }

  fn jam_default_name(&self) -> String {
    let nickname = self.settings.nickname.trim();
    if !nickname.is_empty() {
      return nickname.to_string();
    }
    std::env::var("USERNAME")
      .or_else(|_| std::env::var("USER"))
      .ok()
      .map(|name| name.trim().to_string())
      .filter(|name| !name.is_empty())
      .unwrap_or_else(|| protocol::DEFAULT_GUEST_NAME.to_string())
  }

  /// Typed name, otherwise saved name, otherwise default name.
  fn jam_pick_name(&self) -> String {
    let typed = self.ui.jam_panel.name.trim();
    let saved = self.settings.jam_name.trim();
    let name = if typed.is_empty() { saved } else { typed };
    protocol::sanitize_name(&if name.is_empty() {
      self.jam_default_name()
    } else {
      name.to_string()
    })
  }

  fn jam_relay(&self) -> Option<String> {
    let relay = self.settings.jam_relay.trim();
    (!relay.is_empty()).then(|| relay.to_string())
  }

  fn jam_rendezvous(&self) -> Option<String> {
    let url = self.settings.jam_rendezvous.trim();
    (!url.is_empty()).then(|| url.to_string())
  }

  fn jam_wire(&self, track: &Track) -> Option<WireTrack> {
    self.jam_carried(track).and_then(WireTrack::sanitized)
  }

  /// A track as the others get it, with its chosen video. A choice made here is in the table: the saved copies are not
  /// searched, for each of the thousands of tracks an addition can hold.
  fn jam_carried(&self, track: &Track) -> Option<WireTrack> {
    let mut wire = WireTrack::from_track(track, &self.data.platform)?;
    if wire.video.is_none() {
      wire.video = self.data.chosen_in_table(track).map(str::to_string);
    }
    Some(wire)
  }

  /// Outside a jam: nothing. In a jam: toast, the calling function stops.
  pub(crate) fn jam_unavailable(&self) -> Option<Vec<Effect>> {
    self
      .jam
      .as_ref()
      .map(|_| vec![self.jam_toast(BLOCKED, &[])])
  }

  /// Turns the player's shuffle on or off. A jam guest only shows it: the order is the host's.
  pub(crate) fn set_player_shuffle(&mut self, on: bool) {
    if self.jam_is_guest() {
      self.player.mirror_shuffle(on);
    } else {
      self.player.set_shuffle(on);
      self.jam_follow_queue();
    }
  }

  /// Carries a reorder of the player's queue over to the jam entries, which run parallel to it. To call
  /// right after whatever may reorder; outside a jam, the reorder is dropped.
  pub(crate) fn jam_follow_queue(&mut self) {
    let Some(order) = self.player.take_reorder() else {
      return;
    };
    let Some(jam) = self.jam.as_mut() else {
      return;
    };
    let entries: Vec<EntryMeta> = order
      .iter()
      .filter_map(|&old| jam.entries.get(old).cloned())
      .collect();
    if entries.len() == jam.entries.len() {
      jam.entries = entries;
    }
  }

  /// `uid` of the known current track: that of the entry played on the host, that of the state received on the guest.
  pub(crate) fn jam_known_uid(&self) -> Option<u64> {
    let jam = self.jam.as_ref()?;
    if jam.is_guest() {
      return jam.host_uid();
    }
    let index = self.player.index?;
    let current = self.player.current.as_ref()?;
    self
      .player
      .queue
      .get(index)?
      .is_same(current, &self.data.platform)
      .then(|| jam.entries.get(index).map(|entry| entry.uid))?
  }

  pub(crate) fn jam_queue_uid(&self, index: usize) -> Option<u64> {
    self.jam.as_ref()?.entries.get(index).map(|entry| entry.uid)
  }

  /// Outside a jam: `None`. Host: applies the command. Guest: sends it to the host.
  pub(crate) fn jam_divert(&mut self, op: Op) -> Option<Vec<Effect>> {
    let jam = self.jam.as_mut()?;
    if jam.is_host() {
      return Some(self.jam_apply(0, 0, op));
    }
    // The host alone moves through a blind test: it would refuse, so nothing is asked.
    if (op.starts_track() || matches!(op, Op::Seek { .. }))
      && let Some(refused) = self.blind_unavailable()
    {
      return Some(refused);
    }
    let Some(jam) = self.jam.as_mut() else {
      return Some(Vec::new());
    };
    if jam.phase != Phase::Live {
      return Some(vec![self.jam_toast(RECONNECTING, &[])]);
    }
    jam.next_cmd += 1;
    let id = jam.next_cmd;
    Some(vec![Effect::JamSend(super::JamOut::Command { id, op })])
  }

  /// Command carrying tracks: local ones are removed with a toast, nothing is sent without a remaining track.
  fn jam_tracks_op(
    &mut self,
    tracks: Vec<Track>,
    make: impl FnOnce(Vec<WireTrack>) -> Op,
  ) -> Vec<Effect> {
    let total = tracks.len();
    let mut wire: Vec<WireTrack> = tracks
      .iter()
      .filter_map(|track| self.jam_wire(track))
      .collect();
    let skipped = total - wire.len();
    let cut = wire.len().saturating_sub(MAX_TRACKS_PER_OP);
    wire.truncate(MAX_TRACKS_PER_OP);
    let mut effects = Vec::new();
    if skipped == 1 && total == 1 {
      effects.push(self.jam_toast(LOCAL_REFUSED, &[]));
    } else if skipped > 0 {
      effects.push(self.jam_toast(
        "{count} local files skipped",
        &[("count", &skipped.to_string())],
      ));
    }
    if cut > 0 {
      effects.push(self.jam_toast(
        "{count} tracks over the limit were skipped",
        &[("count", &cut.to_string())],
      ));
    }
    if !wire.is_empty() {
      effects.extend(self.jam_divert(make(wire)).unwrap_or_default());
    }
    effects
  }

  pub(crate) fn jam_add(&mut self, tracks: Vec<Track>, next: bool) -> Vec<Effect> {
    self.jam_tracks_op(tracks, |tracks| Op::Add { tracks, next })
  }

  pub(crate) fn jam_play_now(&mut self, tracks: Vec<Track>) -> Vec<Effect> {
    self.jam_tracks_op(tracks, |tracks| Op::PlayNow { tracks })
  }

  /// Removal of queue entries, by index.
  pub(crate) fn jam_remove_indices(&mut self, indices: &[usize]) -> Vec<Effect> {
    let uids: Vec<u64> = indices
      .iter()
      .filter_map(|&index| self.jam_queue_uid(index))
      .collect();
    if uids.is_empty() {
      return Vec::new();
    }
    self.jam_divert(Op::Remove { uids }).unwrap_or_default()
  }

  pub(crate) fn jam_toggle_play(&mut self) -> Option<Vec<Effect>> {
    let jam = self.jam.as_ref()?;
    let playing = if jam.is_host() {
      self.playback.is_playing
    } else {
      jam.host.as_ref().is_some_and(|view| view.state.playing)
    };
    self.jam_divert(if playing { Op::Pause } else { Op::Play })
  }

  pub(crate) fn jam_step(&mut self, back: bool) -> Option<Vec<Effect>> {
    self.jam.as_ref()?;
    let from = self.jam_known_uid();
    self.jam_divert(if back {
      Op::Prev { from }
    } else {
      Op::Next { from }
    })
  }

  pub(crate) fn jam_seek(&mut self, target: Duration) -> Option<Vec<Effect>> {
    self.jam.as_ref()?;
    self.jam_divert(Op::Seek {
      pos_ms: millis(target),
    })
  }

  // ---- Host: applying commands ----

  /// Applies the command of `by` (0: the host). A refusal goes to the guest, or becomes a toast on the host.
  pub(crate) fn jam_apply(&mut self, by: u32, id: u64, op: Op) -> Vec<Effect> {
    match self.jam_exec(by, id, op) {
      Ok(effects) => effects,
      Err(reason) if by == 0 => self.jam_reject_toast(reason).into_iter().collect(),
      Err(reason) => vec![Effect::JamSend(JamOut::Reject { to: by, id, reason })],
    }
  }

  fn jam_reject_toast(&self, reason: RejectReason) -> Option<Effect> {
    match reason {
      RejectReason::LocalFile => Some(self.jam_toast(LOCAL_REFUSED, &[])),
      RejectReason::QueueFull | RejectReason::TooMany => {
        Some(self.jam_toast("The Jam queue is full", &[]))
      }
      other => {
        tracing::debug!(?other, "jam command rejected");
        None
      }
    }
  }

  fn jam_notice(
    &self,
    kind: NoticeKind,
    by: u32,
    name: &str,
    title: Option<String>,
    count: Option<u32>,
  ) -> Vec<Effect> {
    let notice = Notice {
      kind,
      by,
      name: name.to_string(),
      title,
      count,
    };
    let mut effects = Vec::new();
    if by != 0 {
      effects.push(toast_effect(&self.jam_notice_text(&notice)));
    }
    effects.push(Effect::JamSend(JamOut::Notice(notice)));
    effects
  }

  fn jam_notice_text(&self, notice: &Notice) -> String {
    let name = notice.name.as_str();
    match notice.kind {
      NoticeKind::Joined => self.jam_text("{name} joined the Jam", &[("name", name)]),
      NoticeKind::Left => self.jam_text("{name} left the Jam", &[("name", name)]),
      NoticeKind::Paused => self.jam_text("{name} paused", &[("name", name)]),
      NoticeKind::Resumed => self.jam_text("{name} resumed playback", &[("name", name)]),
      NoticeKind::ResolveFailed => {
        self.jam_text("{name} couldn't play this track", &[("name", name)])
      }
      NoticeKind::Added => match (&notice.title, notice.count) {
        (Some(title), _) => {
          self.jam_text("{name} added {title}", &[("name", name), ("title", title)])
        }
        (None, count) => self.jam_text(
          "{name} added {count} tracks",
          &[("name", name), ("count", &count.unwrap_or(0).to_string())],
        ),
      },
    }
  }

  /// Tracks of a command, sanitized; refusal before any change.
  fn jam_validate(&self, tracks: Vec<WireTrack>) -> Result<Vec<WireTrack>, RejectReason> {
    if tracks.is_empty() {
      return Err(RejectReason::Invalid);
    }
    if tracks.len() > MAX_TRACKS_PER_OP {
      return Err(RejectReason::TooMany);
    }
    let mut valid = Vec::with_capacity(tracks.len());
    for track in tracks {
      if track.platform == "local" {
        return Err(RejectReason::LocalFile);
      }
      valid.push(track.sanitized().ok_or(RejectReason::Invalid)?);
    }
    if self.player.queue.len() + valid.len() > MAX_QUEUE {
      return Err(RejectReason::QueueFull);
    }
    let mut queue = self.jam_wire_queue();
    queue
      .entries
      .extend(valid.iter().cloned().map(|track| Entry {
        uid: u64::MAX,
        by: 0,
        by_name: protocol::DEFAULT_GUEST_NAME.to_string(),
        track,
      }));
    if !queue.fits_in_frame() {
      return Err(RejectReason::QueueFull);
    }
    Ok(valid)
  }

  /// Inserts at `at` into the queue and the metadata, keeping the index and history consistent. `next`:
  /// asked to play next, right after the current track, where `at` is.
  fn jam_insert(
    &mut self,
    at: usize,
    by: u32,
    name: &str,
    tracks: Vec<WireTrack>,
    next: bool,
  ) -> usize {
    let at = at.min(self.player.queue.len());
    let count = tracks.len();
    if let Some(jam) = self.jam.as_mut() {
      let metas: Vec<EntryMeta> = (0..count)
        .map(|_| EntryMeta {
          uid: jam.fresh_uid(),
          by,
          by_name: name.to_string(),
        })
        .collect();
      jam.entries.splice(at..at, metas);
    }
    let tracks = tracks.into_iter().map(WireTrack::into_track).collect();
    if next {
      self.player.insert_next(tracks)
    } else {
      self.player.insert_at(at, tracks)
    }
  }

  fn jam_remove(&mut self, indices: &[usize]) {
    let removed: HashSet<usize> = indices.iter().copied().collect();
    self.player.remove_from_queue(indices);
    if let Some(jam) = self.jam.as_mut() {
      let mut position = 0;
      jam.entries.retain(|_| {
        let keep = !removed.contains(&position);
        position += 1;
        keep
      });
    }
  }

  fn jam_play_at(&mut self, index: usize) -> Vec<Effect> {
    let step = self.player.play_at(index);
    self.apply_next(step, None)
  }

  fn jam_added(&self, by: u32, name: &str, tracks: &[WireTrack]) -> Vec<Effect> {
    let title = (tracks.len() == 1)
      .then(|| tracks[0].title.clone())
      .flatten();
    let count = u32::try_from(tracks.len()).ok();
    self.jam_notice(NoticeKind::Added, by, name, title, count)
  }

  fn jam_exec(&mut self, by: u32, id: u64, op: Op) -> Result<Vec<Effect>, RejectReason> {
    let Some(jam) = self.jam.as_ref() else {
      return Ok(Vec::new());
    };
    // During a blind test, the guests move neither the extract nor the queue's place.
    if by != 0 && self.blind_active() && (op.starts_track() || matches!(op, Op::Seek { .. })) {
      return Err(RejectReason::Invalid);
    }
    let name = jam.name_of(by);
    match op {
      Op::Play => {
        let mut effects = if self.player.current.is_none() {
          if self.player.queue.is_empty() {
            return Ok(Vec::new());
          }
          self.jam_play_at(0)
        } else if self.playback.is_playing || self.player.loading {
          return Ok(Vec::new());
        } else {
          self.toggle_play()
        };
        effects.extend(self.jam_notice(NoticeKind::Resumed, by, &name, None, None));
        Ok(effects)
      }
      Op::Pause => {
        if !self.playback.is_playing || self.player.loading {
          return Ok(Vec::new());
        }
        let mut effects = self.toggle_play();
        effects.extend(self.jam_notice(NoticeKind::Paused, by, &name, None, None));
        Ok(effects)
      }
      Op::Seek { pos_ms } => {
        if self.player.current.is_none() || self.player.loading {
          return Ok(Vec::new());
        }
        let mut target = Duration::from_millis(pos_ms);
        let duration = self.duration_secs();
        if duration > 0.0 {
          target = target.min(Duration::from_secs_f64(duration));
        }
        self.playback.position = target;
        Ok(vec![Effect::AudioSeek(target)])
      }
      Op::Next { from } => {
        if from.is_some() && from != self.jam_known_uid() {
          return Ok(Vec::new());
        }
        Ok(self.go_next(false, None))
      }
      Op::Prev { from } => {
        if from.is_some() && from != self.jam_known_uid() {
          return Ok(Vec::new());
        }
        Ok(self.go_prev())
      }
      Op::Add { tracks, next } => {
        let tracks = self.jam_validate(tracks)?;
        let at = if next {
          self.player.index.map_or(0, |index| index + 1)
        } else {
          self.player.queue.len()
        };
        let mut effects = self.jam_added(by, &name, &tracks);
        let at = self.jam_insert(at, by, &name, tracks, next);
        if self.player.current.is_none() {
          effects.extend(self.jam_play_at(at));
        }
        Ok(effects)
      }
      Op::PlayNow { tracks } => {
        let tracks = self.jam_validate(tracks)?;
        let at = self.player.index.map_or(0, |index| index + 1);
        let mut effects = self.jam_added(by, &name, &tracks);
        let at = self.jam_insert(at, by, &name, tracks, false);
        effects.extend(self.jam_play_at(at));
        Ok(effects)
      }
      Op::PlayEntry { uid } => {
        let index = jam.index_of(uid).ok_or(RejectReason::UnknownEntry)?;
        Ok(self.jam_play_at(index))
      }
      Op::Remove { uids } => {
        if uids.is_empty() {
          return Ok(Vec::new());
        }
        if uids.len() > MAX_QUEUE {
          return Err(RejectReason::TooMany);
        }
        let uids: HashSet<u64> = uids.into_iter().collect();
        let indices: Vec<usize> = jam
          .entries
          .iter()
          .enumerate()
          .filter(|(_, entry)| uids.contains(&entry.uid))
          .map(|(index, _)| index)
          .collect();
        if indices.is_empty() {
          return Err(RejectReason::UnknownEntry);
        }
        self.jam_remove(&indices);
        Ok(Vec::new())
      }
      Op::Move { uid, to } => {
        let from = jam.index_of(uid).ok_or(RejectReason::UnknownEntry)?;
        let to = usize::try_from(to)
          .unwrap_or(usize::MAX)
          .min(self.player.queue.len().saturating_sub(1));
        self.player.move_in_queue(from, to);
        if let Some(jam) = self.jam.as_mut() {
          track_sort::move_item(&mut jam.entries, from, to);
        }
        Ok(Vec::new())
      }
      Op::Clear => {
        let keep = self.player.index;
        let indices: Vec<usize> = (0..self.player.queue.len())
          .filter(|&index| Some(index) != keep)
          .collect();
        self.jam_remove(&indices);
        Ok(Vec::new())
      }
      Op::Shuffle { on } => {
        self.set_player_shuffle(on);
        Ok(Vec::new())
      }
      Op::Repeat { on } => {
        self.player.repeat = on;
        Ok(Vec::new())
      }
      Op::Sound {
        sound,
        smooth,
        preset,
      } => Ok(self.jam_exec_sound(by, id, sound, smooth, preset)),
    }
  }

  // ---- Shared effects ----

  /// Host: applies the effects requested by `by` (last one wins) and applies them locally.
  fn jam_exec_sound(
    &mut self,
    by: u32,
    id: u64,
    sound: JamSound,
    smooth: bool,
    preset: Option<String>,
  ) -> Vec<Effect> {
    let Some(jam) = self.jam.as_mut() else {
      return Vec::new();
    };
    let shared = jam.shared.get_or_insert_with(SharedSound::default);
    shared.sv += 1;
    shared.by = by;
    shared.smooth = smooth;
    shared.preset = preset.filter(|id| is_default_preset(id));
    shared.sound = sound.sanitized();
    if by != 0 {
      shared.acknowledge(by, id);
    }
    self.jam_show_shared(smooth)
  }

  /// Brings the current sound to the jam effects, with the current personal settings (volume, equalizer).
  fn jam_show_shared(&mut self, smooth: bool) -> Vec<Effect> {
    let Some(shared) = self.jam.as_ref().and_then(|jam| jam.shared.as_ref()) else {
      return Vec::new();
    };
    let target = shared.sound.apply_to(self.sound_target());
    self.move_sound_to(target, smooth)
  }

  /// Sends effects to the host (or applies them, on the host). On the guest, the command stays pending
  /// of acknowledgement: states received in the meantime do not overwrite the local preview.
  fn jam_send_sound(
    &mut self,
    sound: JamSound,
    smooth: bool,
    preset: Option<String>,
  ) -> Vec<Effect> {
    let host = self.jam_is_host();
    let effects = self
      .jam_divert(Op::Sound {
        sound,
        smooth,
        preset,
      })
      .unwrap_or_default();
    if !host && let Some(jam) = self.jam.as_mut().filter(|jam| jam.phase == Phase::Live) {
      jam.sound_pending = Some(jam.next_cmd);
    }
    effects
  }

  /// Slider release: sends the shared effects if they differ from the jam's. A `Set` alone does not
  /// ever go through here: above 50 frames per second the host cuts off the guest.
  pub(crate) fn jam_commit_sound(&mut self) -> Vec<Effect> {
    let live = JamSound::from_sound(&self.ui.audio.live);
    let differs = self.jam.as_ref().is_some_and(|jam| {
      (jam.is_host() || jam.phase == Phase::Live)
        && jam
          .shared
          .as_ref()
          .is_none_or(|shared| shared.sound != live)
    });
    if differs {
      self.jam_send_sound(live, false, None)
    } else {
      Vec::new()
    }
  }

  /// Preset chosen during a jam: only the shared fields are sent; the preset volume (Distortion
  /// 1.25) and the equalizer stay the user's. Immediate local preview on the guest.
  pub(crate) fn jam_apply_preset(&mut self, preset: &Preset) -> Vec<Effect> {
    let sound = JamSound::from_sound(&preset.settings);
    let id = is_default_preset(&preset.id).then(|| preset.id.clone());
    let mut effects = Vec::new();
    // Once the personal sound is set aside (not while joining): what moves here stays in the jam.
    if self.jam.as_ref().is_some_and(|jam| jam.personal.is_some()) {
      // The ambience is not shared: it follows the preset here only.
      let mut target = Sound {
        rain: preset.settings.rain,
        vinyl: preset.settings.vinyl,
        ..self.sound_target()
      };
      if self.jam_is_guest()
        && self
          .jam
          .as_ref()
          .is_some_and(|jam| jam.phase == Phase::Live)
      {
        target = sound.apply_to(target);
      }
      effects.extend(self.move_sound_to(target, true));
    }
    effects.extend(self.jam_send_sound(sound, true, id));
    effects
  }

  /// "Reset audio settings": the jam effects go back to the default values for everyone.
  pub(crate) fn jam_reset_sound(&mut self) -> Vec<Effect> {
    if self.jam.is_none() {
      return Vec::new();
    }
    self.jam_send_sound(JamSound::default(), false, Some(DEFAULT_PRESET.to_string()))
  }

  /// Entering a jam: keeps the personal sound (once only) and makes final the one being
  /// transitioned. Returns the effects to send to the engine.
  fn jam_capture_sound(&mut self) -> Vec<Effect> {
    let had_tween = self.ui.audio.tween.is_some();
    let first = self.jam.as_ref().is_none_or(|jam| jam.personal.is_none());
    let live = self.settled_sound();
    let mut effects = Vec::new();
    if had_tween {
      effects.push(Effect::AudioSound(Box::new(live.to_engine())));
      if first {
        // The preset outside a jam was only written at the end of its transition.
        effects.extend(self.persist_sound());
      }
    }
    if let Some(jam) = self.jam.as_mut()
      && jam.personal.is_none()
    {
      jam.personal = Some(live);
    }
    effects
  }

  /// Guest: applies the effects of the received state, unless a guest command is not yet acknowledged.
  fn jam_guest_sound(&mut self, received: &SharedSound) -> Vec<Effect> {
    let Some(jam) = self.jam.as_mut() else {
      return Vec::new();
    };
    let mut acknowledged = false;
    if let Some(pending) = jam.sound_pending {
      if received.ack_of(jam.me).is_none_or(|ack| ack < pending) {
        return Vec::new();
      }
      jam.sound_pending = None;
      acknowledged = true;
    }
    let first = jam.shared.is_none();
    let changed = jam
      .shared
      .as_ref()
      .is_none_or(|known| known.sv != received.sv || known.sound != received.sound);
    jam.shared = Some(received.clone());
    if !changed && !acknowledged {
      return Vec::new();
    }
    // Admission, reconnection or refusal: no transition, the track loads with the right sound.
    self.jam_show_shared(received.smooth && !first)
  }

  // ---- Host: counters and broadcast ----

  /// `start_current`: a track starts on the host.
  pub(crate) fn jam_on_start(&mut self, crossfade: bool) {
    if let Some(jam) = self.jam.as_mut().filter(|jam| jam.is_host()) {
      jam.start += 1;
      jam.pending_fade = crossfade;
      jam.position_at = None;
    }
  }

  /// Repeat: the same track restarts on the host.
  pub(crate) fn jam_on_restart(&mut self) {
    if let Some(jam) = self.jam.as_mut().filter(|jam| jam.is_host()) {
      jam.start += 1;
      jam.position_at = None;
    }
  }

  /// Position published by the engine.
  pub(crate) fn jam_on_position(&mut self) {
    if let Some(jam) = self.jam.as_mut().filter(|jam| jam.is_host()) {
      jam.position_at = Some(Instant::now());
    }
  }

  /// The track is loaded on the host.
  pub(crate) fn jam_on_loaded(&mut self) {
    if let Some(jam) = self.jam.as_mut().filter(|jam| jam.is_host()) {
      jam.failures = 0;
    }
  }

  /// Resolution failure. Host: tries the next track, three times at most in a row. Guest: tells the host.
  pub(crate) fn jam_resolve_failed(&mut self) -> Vec<Effect> {
    let uid = self.jam_known_uid();
    if self.jam.is_none() {
      return Vec::new();
    }
    let mut effects = self.close_listen(End::Error);
    if let Some(jam) = self.jam.as_mut().filter(|jam| jam.is_host()) {
      if jam.failures < 3 {
        jam.failures += 1;
        effects.extend(self.go_next(false, None));
      }
      return effects;
    }
    effects.push(self.jam_toast("Couldn't play this track, waiting for the next one", &[]));
    if let Some(uid) = uid {
      effects.push(Effect::JamSend(JamOut::Report { uid }));
    }
    effects
  }

  fn jam_wire_queue(&self) -> QueueState {
    let Some(jam) = self.jam.as_ref() else {
      return QueueState::default();
    };
    let entries = jam
      .entries
      .iter()
      .zip(&self.player.queue)
      .filter_map(|(meta, track)| {
        self.jam_carried(track).map(|track| Entry {
          uid: meta.uid,
          by: meta.by,
          by_name: meta.by_name.clone(),
          track,
        })
      })
      .collect();
    QueueState {
      qv: jam.qv,
      entries,
    }
  }

  /// After each message: the host broadcasts what changed.
  pub(crate) fn jam_after_update(&mut self, mut effects: Vec<Effect>) -> Vec<Effect> {
    let Some(jam) = self.jam.as_ref() else {
      return effects;
    };
    if !jam.is_host() || jam.phase != Phase::Live {
      return effects;
    }
    debug_assert_eq!(jam.entries.len(), self.player.queue.len());
    debug_assert!(!self.player.has_reorder());
    self.jam_repair_entries();
    let now = Instant::now();
    let seeks = effects
      .iter()
      .filter(|effect| matches!(effect, Effect::AudioSeek(_)))
      .count() as u64;
    let uid = self.jam_known_uid();
    let playing = self.playback.is_playing && !self.player.loading;
    let (shuffle, repeat) = (self.player.shuffle, self.player.repeat);
    let position = self.playback.position;
    let live = self.ui.audio.live;
    let holds = self.blind_holds_state();
    let current = match self.blind_wire() {
      Some((track, extract)) => Some(Current {
        uid: None,
        track,
        blind: Some(extract),
      }),
      None => self
        .player
        .current
        .as_ref()
        .and_then(|track| self.jam_carried(track))
        .map(|track| Current {
          uid,
          track,
          blind: None,
        }),
    };
    let Some(jam) = self.jam.as_ref() else {
      return effects;
    };
    let uids: Vec<u64> = jam.entries.iter().map(|entry| entry.uid).collect();
    let queue_changed = jam.sent_queue.as_deref() != Some(uids.as_slice());
    let mut queue = queue_changed.then(|| self.jam_wire_queue());
    let Some(jam) = self.jam.as_mut() else {
      return effects;
    };
    jam.seek += seeks;
    if seeks > 0 {
      jam.position_at = Some(now);
    }
    if playing && !jam.sent.is_some_and(|sent| sent.playing) {
      jam.position_at = Some(now);
    }
    let sent = Sent {
      uid,
      start: jam.start,
      seek: jam.seek,
      playing,
      shuffle,
      repeat,
      sv: jam.shared.as_ref().map_or(0, |shared| shared.sv),
    };
    if let Some(queue) = queue.as_mut() {
      jam.qv += 1;
      queue.qv = jam.qv;
      jam.sent_queue = Some(uids);
      effects.push(Effect::JamSend(JamOut::Queue(queue.clone())));
    }
    if !holds && (jam.sent != Some(sent) || jam.force) {
      jam.pv += 1;
      let state = PlaybackState {
        pv: jam.pv,
        current,
        start: sent.start,
        seek: sent.seek,
        playing,
        pos_ms: millis(sync::host_position(
          position,
          jam.position_at,
          playing,
          now,
          JamSound::from_sound(&live).rate(),
        )),
        at_ms: 0,
        shuffle,
        repeat,
        fade: jam.pending_fade,
        sound: jam.shared.clone().unwrap_or_default(),
      };
      jam.sent = Some(sent);
      jam.force = false;
      jam.pending_fade = false;
      effects.push(Effect::JamSend(JamOut::Playback {
        state: Box::new(state),
        at: now,
      }));
    }
    effects
  }

  /// Production safety net: `entries` always follows `player.queue`.
  fn jam_repair_entries(&mut self) {
    let len = self.player.queue.len();
    let name = self
      .jam
      .as_ref()
      .map(|jam| jam.name_of(0))
      .unwrap_or_default();
    let Some(jam) = self.jam.as_mut() else {
      return;
    };
    jam.entries.truncate(len);
    while jam.entries.len() < len {
      let uid = jam.fresh_uid();
      jam.entries.push(EntryMeta {
        uid,
        by: 0,
        by_name: name.clone(),
      });
    }
  }

  // ---- Messages ----

  pub(crate) fn update_jam(&mut self, message: JamMessage) -> Vec<Effect> {
    match message {
      JamMessage::Event(_, event) => self.jam_event(*event),
      JamMessage::TaskEnded(_, cause) => {
        let Some(jam) = self.jam.as_ref() else {
          return Vec::new();
        };
        let cause = if jam.stopping {
          EndCause::Stopped
        } else {
          cause
        };
        self.jam_ended(cause)
      }
      JamMessage::Heartbeat => {
        if let Some(jam) = self.jam.as_mut() {
          jam.force = true;
        }
        Vec::new()
      }
      JamMessage::TogglePanel => {
        self.jam_toggle_panel();
        Vec::new()
      }
      JamMessage::Start => self.jam_start(),
      JamMessage::CodeInput(code) => {
        self.ui.jam_panel.code = typed_code(&code);
        Vec::new()
      }
      JamMessage::NameInput(name) => {
        self.ui.jam_panel.name = name;
        Vec::new()
      }
      JamMessage::Paste => vec![Effect::JamPaste],
      JamMessage::Pasted(text) => {
        if let Some(text) = text {
          self.ui.jam_panel.code = pasted_code(&text);
        }
        Vec::new()
      }
      JamMessage::Join => self.jam_join(),
      JamMessage::Invited(code) => self.jam_invited(code),
      JamMessage::AcceptInvite(code) => self.jam_accept_invite(&code),
      JamMessage::CopyCode => {
        let Some(ticket) = self.jam.as_ref().and_then(|jam| jam.ticket.clone()) else {
          return Vec::new();
        };
        vec![
          Effect::CopyText(ticket),
          toast_effect_kind(&self.i18n.t("Code copied"), ToastKind::Success),
        ]
      }
      JamMessage::CopyLink => {
        let Some(code) = self.jam.as_ref().and_then(|jam| jam.short_code()) else {
          return Vec::new();
        };
        vec![
          Effect::CopyText(link::page_link(&code)),
          toast_effect_kind(&self.i18n.t("Link copied"), ToastKind::Success),
        ]
      }
      JamMessage::DiscordButton(on) => {
        if let Some(jam) = self.jam.as_mut().filter(|jam| jam.is_host()) {
          jam.discord_button = on;
        }
        Vec::new()
      }
      JamMessage::Kick(id) => {
        let guest = self.jam.as_ref().is_some_and(|jam| {
          jam.is_host() && jam.participants.iter().any(|one| one.id == id && !one.host)
        });
        guest
          .then_some(Effect::JamSend(JamOut::Kick(id)))
          .into_iter()
          .collect()
      }
      JamMessage::Leave | JamMessage::End => {
        let Some(jam) = self.jam.as_mut() else {
          return Vec::new();
        };
        jam.stopping = true;
        vec![Effect::JamSend(JamOut::Stop)]
      }
    }
  }

  fn jam_toggle_panel(&mut self) {
    let was_open = self.ui.jam_panel.open;
    self.ui.jam_panel.open = !was_open;
    // The name the others will see is never sent without being shown.
    if !was_open && self.ui.jam_panel.name.trim().is_empty() {
      self.ui.jam_panel.name = self.jam_pick_name();
    }
    if self.view_motion.enabled {
      self
        .ui
        .jam_panel
        .motion
        .set_open(was_open, !was_open, self.now);
    }
  }

  // ---- Invite links ----

  /// A link only leads to a question, asked by [`App::jam_ask_invite`] once the screen is free.
  fn jam_invited(&mut self, code: JamCode) -> Vec<Effect> {
    if self.jam.is_some() {
      return vec![self.jam_toast(LEAVE_FIRST, &[])];
    }
    self.ui.jam_panel.invite = Some(code);
    Vec::new()
  }

  /// Code of the question of an invitation on screen.
  fn jam_asked(&self) -> Option<&JamCode> {
    match self.dialog_action.as_deref() {
      Some(Message::Jam(JamMessage::AcceptInvite(code))) if self.dialog.is_some() => Some(code),
      _ => None,
    }
  }

  /// Another dialog is about to replace the question of an invitation: it is asked again after.
  pub(crate) fn jam_requeue_invite(&mut self) {
    if self.ui.jam_panel.invite.is_none() {
      self.ui.jam_panel.invite = self.jam_asked().cloned();
    }
  }

  /// Asks about the waiting invitation, once neither the import screen nor another dialog holds the screen.
  /// A newer link replaces the question of the previous one.
  pub(crate) fn jam_ask_invite(&mut self) -> Vec<Effect> {
    if self.import_waiting() || (self.dialog.is_some() && self.jam_asked().is_none()) {
      return Vec::new();
    }
    let Some(code) = self.ui.jam_panel.invite.take() else {
      return Vec::new();
    };
    if self.jam.is_some() {
      return vec![self.jam_toast(LEAVE_FIRST, &[])];
    }
    let mut effects = Vec::new();
    // The compact layout draws no dialog.
    if self.window.mini.is_some() && self.compact_layout() {
      effects.extend(self.dispatch(Message::ToggleMiniMode));
    }
    self.close_menu();
    let name = self.jam_pick_name();
    self.dialog = Some(Dialog {
      title: self.i18n.t("Join this Jam?"),
      body: self.jam_text(
        "Code {code}. The other participants will see your name, {name}, and may see your IP address.",
        &[("code", &code.display()), ("name", &name)],
      ),
      cancel: self.i18n.t("Cancel"),
      confirm: Some(self.i18n.t("Join")),
    });
    self.dialog_action = Some(Box::new(Message::Jam(JamMessage::AcceptInvite(code))));
    effects.push(Effect::FocusOverlay);
    effects
  }

  /// "Join" of the question: the same path as the "Join" button of the panel.
  fn jam_accept_invite(&mut self, code: &JamCode) -> Vec<Effect> {
    if self.jam.is_some() {
      return vec![self.jam_toast(LEAVE_FIRST, &[])];
    }
    self.ui.jam_panel.code = code.display();
    if !self.ui.jam_panel.open {
      self.jam_toggle_panel();
    }
    self.jam_join()
  }

  /// Cuts radio and pending autoplay: nothing must lengthen the queue during a jam.
  fn jam_reset_auto(&mut self) {
    self.ui.autoplay_waiting = false;
    self.ui.autoplay_loading = false;
    self.ui.autoplay_found = None;
    self.ui.radio_waiting = false;
    self.ui.radio_loading = false;
  }

  fn jam_start(&mut self) -> Vec<Effect> {
    if self.jam.is_some() {
      return Vec::new();
    }
    let name = self.jam_pick_name();
    // A solo blind test ends here: the jam takes the queue from before it.
    let mut effects = if self.blind_active() {
      self.blind_finish()
    } else {
      Vec::new()
    };
    self.player.stop_radio();
    self.player.my_wave = false;
    self.jam_reset_auto();
    let unusable: Vec<usize> = self
      .player
      .queue
      .iter()
      .enumerate()
      .filter(|(_, track)| self.jam_wire(track).is_none())
      .map(|(index, _)| index)
      .collect();
    self.player.remove_from_queue(&unusable);
    if !unusable.is_empty() {
      effects.push(self.jam_toast(
        "{count} local files skipped",
        &[("count", &unusable.len().to_string())],
      ));
    }
    let overflow: Vec<usize> = (MAX_QUEUE..self.player.queue.len()).collect();
    self.player.remove_from_queue(&overflow);
    if self
      .player
      .current
      .as_ref()
      .is_some_and(|track| track.is_local())
    {
      effects.push(Effect::AudioPause);
      self.player.current = None;
      self.player.index = None;
      self.playback.is_playing = false;
    }
    // Platform frozen: changing the search platform during the jam does not touch tracks already queued.
    let session = self.data.platform.clone();
    for track in self
      .player
      .queue
      .iter_mut()
      .chain(self.player.current.as_mut())
    {
      if track.platform.as_deref().is_none_or(str::is_empty) {
        let platform = effective_platform(track, &session);
        track.platform = (!platform.is_empty()).then_some(platform);
      }
    }
    effects.extend(self.leave_track_sound());
    effects.extend(self.jam_capture_sound());
    // The entries are built from the queue as it is now: an earlier reorder does not concern them.
    self.player.take_reorder();
    let mut jam = JamState::new(Role::Host, &name);
    jam.personal = Some(self.ui.audio.live);
    jam.shared = Some(self.jam_initial_sound());
    for _ in 0..self.player.queue.len() {
      let uid = jam.fresh_uid();
      jam.entries.push(EntryMeta {
        uid,
        by: 0,
        by_name: name.clone(),
      });
    }
    self.jam = Some(Box::new(jam));
    if !self.ui.jam_panel.name.trim().is_empty() && self.settings.jam_name != name {
      self.settings.jam_name.clone_from(&name);
      effects.extend(self.save_settings());
    }
    effects.push(Effect::JamHost {
      name,
      relay: self.jam_relay(),
      rendezvous: self.jam_rendezvous(),
    });
    effects
  }

  fn jam_join(&mut self) -> Vec<Effect> {
    let ticket = self.ui.jam_panel.code.trim().to_string();
    if self.jam.is_some() || ticket.is_empty() {
      return Vec::new();
    }
    let name = self.jam_pick_name();
    let mut effects = if self.blind_active() {
      self.blind_finish()
    } else {
      Vec::new()
    };
    effects.extend(self.leave_track_sound());
    self.jam = Some(Box::new(JamState::new(Role::Guest, &name)));
    if !self.ui.jam_panel.name.trim().is_empty() && self.settings.jam_name != name {
      self.settings.jam_name.clone_from(&name);
      effects.extend(self.save_settings());
    }
    effects.push(Effect::JamJoin {
      ticket,
      name,
      relay: self.jam_relay(),
      rendezvous: self.jam_rendezvous(),
    });
    effects
  }

  fn jam_event(&mut self, event: JamEvent) -> Vec<Effect> {
    if self.jam.is_none() {
      return Vec::new();
    }
    match event {
      JamEvent::Hosting { ticket } => {
        if let Some(jam) = self.jam.as_mut() {
          jam.phase = Phase::Live;
          jam.ticket = Some(ticket);
          jam.sent = None;
          jam.sent_queue = None;
        }
        Vec::new()
      }
      JamEvent::CodeChanged { ticket } if self.jam_is_host() => {
        if let Some(jam) = self.jam.as_mut() {
          jam.ticket = Some(ticket);
        }
        vec![toast_effect_kind(
          &self
            .i18n
            .t("Jam code compromised, a new code was generated"),
          ToastKind::Error,
        )]
      }
      JamEvent::RelayUnreachable => {
        vec![toast_effect_kind(
          &self
            .i18n
            .t("Relay unreachable: only direct connections will work"),
          ToastKind::Error,
        )]
      }
      JamEvent::Joined {
        you,
        participants,
        queue,
        playback,
        anchor,
      } => self.jam_joined(you, participants, queue, playback, anchor),
      JamEvent::Participants(participants) => {
        if let Some(jam) = self.jam.as_mut() {
          jam.participants = protocol::sanitized_participants(participants);
        }
        // Who just left is not waited for.
        self.blind_check_answered()
      }
      JamEvent::GuestAnswer {
        from,
        n,
        choice,
        ms,
      } if self.jam_is_host() => self.blind_answer_from(from, n, choice, ms),
      JamEvent::Blind(message) if self.jam_is_guest() => message
        .sanitized()
        .map_or_else(Vec::new, |message| self.blind_received(message)),
      JamEvent::GuestOp { from, id, op } if self.jam_is_host() => self.jam_apply(from, id, op),
      JamEvent::GuestReport { from, uid: _ } if self.jam_is_host() => {
        let name = self
          .jam
          .as_ref()
          .map(|jam| jam.name_of(from))
          .unwrap_or_default();
        self.jam_notice(NoticeKind::ResolveFailed, from, &name, None, None)
      }
      JamEvent::Queue(queue) if self.jam_is_guest() => {
        let uid = self.jam.as_ref().and_then(|jam| jam.host_uid());
        self.jam_mirror_queue(queue, uid);
        Vec::new()
      }
      JamEvent::Playback { state, anchor } if self.jam_is_guest() => {
        self.jam_guest_playback(state, anchor)
      }
      JamEvent::Notice(notice) => {
        let me = self.jam.as_ref().map_or(0, |jam| jam.me);
        if notice.by == me {
          Vec::new()
        } else {
          vec![toast_effect(&self.jam_notice_text(&notice.sanitized()))]
        }
      }
      JamEvent::Rejected { id, reason } => {
        let mut effects = self.jam_unpend_sound(id);
        effects.extend(self.jam_reject_toast(reason));
        effects
      }
      JamEvent::Reconnecting { attempt } => {
        if let Some(jam) = self.jam.as_mut() {
          jam.phase = Phase::Reconnecting(attempt);
        }
        Vec::new()
      }
      JamEvent::Ended(cause) => self.jam_ended(cause),
      JamEvent::CodeChanged { .. }
      | JamEvent::GuestOp { .. }
      | JamEvent::GuestAnswer { .. }
      | JamEvent::Blind(_)
      | JamEvent::GuestReport { .. }
      | JamEvent::Queue(_)
      | JamEvent::Playback { .. } => Vec::new(),
    }
  }

  /// End of the jam, whatever the cause. The guest gets back its previous queue, paused.
  fn jam_ended(&mut self, cause: EndCause) -> Vec<Effect> {
    let Some(mut jam) = self.jam.take() else {
      return Vec::new();
    };
    // The game ends with the jam. Alone again, the host gets back what was before it; a guest gets back its
    // own queue below.
    let mut effects = if !self.blind_active() {
      Vec::new()
    } else if jam.is_guest() {
      self.blind_abort()
    } else {
      self.blind_finish()
    };
    if let Some(mut personal) = jam.personal.take() {
      // Everyone, host included, gets back their previous effects. Nothing is saved: the disk has always
      // kept the personal sound.
      let live = self.ui.audio.live;
      personal.volume = live.volume;
      personal.eq = live.eq;
      personal.eq_bands = live.eq_bands;
      effects.extend(self.move_sound_to(personal, false));
    }
    if let Some(saved) = jam.saved.take() {
      effects.extend(self.close_listen(End::Stop));
      let token = self.player.token.max(saved.player.token) + 1;
      // The next track must not take the number of one heard in the jam: their listens would be one.
      let track_gen = self.player.track_gen.max(saved.player.track_gen) + 1;
      let radio_gen = self.player.radio_gen.max(saved.player.radio_gen) + 1;
      let crossfade = self.player.crossfade;
      self.player = saved.player;
      self.player.token = token;
      self.player.track_gen = track_gen;
      self.player.radio_gen = radio_gen;
      self.player.loading = false;
      self.player.crossfade = crossfade;
      self.playback = playback_reset(&self.playback);
      effects.push(Effect::AudioPause);
      effects.push(self.state_effect(false));
    }
    // The videos chosen for this jam leave with it.
    self.data.forget_jam_videos();
    let player = &mut self.player;
    player
      .queue
      .iter_mut()
      .chain(&mut player.play_history)
      .chain(&mut player.current)
      .for_each(|track| track.jam_video = None);
    // Host: shuffle and repeat of the jam go back to those of its settings.
    if !jam.is_guest() {
      let scope = self.player.scope.clone();
      let shuffle = scope
        .as_deref()
        .map_or(self.data.shuffle, |scope| self.data.shuffle_on(scope));
      self.set_player_shuffle(shuffle);
      self.player.repeat = self.data.repeat;
    }
    // Host: the current track, played despite its block during the jam, gives way to the next one.
    let current_blocked = self
      .player
      .current
      .as_ref()
      .is_some_and(|track| self.data.is_blocked(track));
    if current_blocked && self.playback.is_playing {
      effects.extend(self.go_next(false, None));
    }
    effects.extend(self.sync_track_sound());
    let text = match cause {
      EndCause::Stopped => None,
      EndCause::HostEnded => Some("The host ended the Jam"),
      EndCause::Alone => Some("The Jam ended because everyone else left"),
      EndCause::Lost => Some("Connection to the Jam was lost"),
      EndCause::InvalidTicket => Some("Invalid invite code"),
      EndCause::CodeNotFound => Some("Code not found or the Jam ended"),
      EndCause::CodeStale => Some("Code expired, or check your system clock"),
      EndCause::Refused(Refusal::Room) => Some("Wrong or expired invite code"),
      EndCause::Refused(Refusal::Full) => Some("This Jam is full"),
      EndCause::Refused(Refusal::Version) => Some("This Jam uses another version of Riff"),
      EndCause::Refused(Refusal::Kicked) => Some("The host removed you from this Jam"),
      EndCause::Transport(_) if jam.is_host() && jam.phase == Phase::Starting => {
        Some("Could not start the Jam")
      }
      EndCause::Transport(_) => Some("Connection to the Jam was lost"),
    };
    if let Some(text) = text {
      let kind = if matches!(cause, EndCause::HostEnded | EndCause::Alone) {
        ToastKind::Info
      } else {
        ToastKind::Error
      };
      effects.push(toast_effect_kind(&self.i18n.t(text), kind));
    }
    effects
  }

  // ---- Guest: mirror ----

  fn jam_joined(
    &mut self,
    you: u32,
    participants: Vec<protocol::Participant>,
    queue: QueueState,
    playback: PlaybackState,
    anchor: Instant,
  ) -> Vec<Effect> {
    let Some(jam) = self.jam.as_mut() else {
      return Vec::new();
    };
    let first = jam.phase == Phase::Starting;
    jam.me = you;
    jam.participants = protocol::sanitized_participants(participants);
    jam.phase = Phase::Live;
    // A new admission starts from the host's state: no pending command, effects reapplied.
    jam.sound_pending = None;
    jam.shared = None;
    if jam.saved.is_none() {
      jam.saved = Some(Box::new(Saved {
        player: self.player.clone(),
      }));
    }
    let host = jam.host_name();
    // Readmitted after the game ended: its last message was missed.
    let over = playback
      .current
      .as_ref()
      .is_none_or(|current| current.blind.is_none());
    let mut effects = if over && self.blind_active() {
      self.blind_abort()
    } else {
      Vec::new()
    };
    effects.extend(self.jam_capture_sound());
    if first {
      self.player.stop_radio();
      self.player.my_wave = false;
      self.jam_reset_auto();
      effects.push(self.jam_toast("You joined {name}'s Jam", &[("name", &host)]));
    }
    self.jam_mirror_queue(queue, playback.current.as_ref().and_then(|c| c.uid));
    effects.extend(self.jam_guest_playback(playback, anchor));
    effects
  }

  /// The host's queue becomes the local queue; the current track is not touched.
  fn jam_mirror_queue(&mut self, queue: QueueState, current_uid: Option<u64>) {
    let mut tracks = Vec::new();
    let mut entries = Vec::new();
    for entry in queue.entries.into_iter().take(MAX_QUEUE) {
      if let Some(track) = entry.track.sanitized() {
        tracks.push(track.into_track());
        entries.push(EntryMeta {
          uid: entry.uid,
          by: entry.by,
          by_name: protocol::sanitize_name(&entry.by_name),
        });
      }
    }
    let Some(jam) = self.jam.as_mut() else {
      return;
    };
    jam.entries = entries;
    let index = current_uid.and_then(|uid| jam.index_of(uid));
    self.player.mirror_queue(tracks, index);
  }

  fn jam_expected(&self, state: &PlaybackState, anchor: Instant, now: Instant) -> Duration {
    let duration = self.duration_secs();
    sync::expected_position(
      state.pos_ms,
      anchor,
      state.playing,
      now,
      (duration > 0.0).then(|| Duration::from_secs_f64(duration)),
      state.sound.sound.rate(),
    )
  }

  /// Jam effects at the start of the host: its current effects, with the default preset that produces them.
  fn jam_initial_sound(&self) -> SharedSound {
    let sound = JamSound::from_sound(&self.ui.audio.live);
    let active = &self.settings.sound.active_preset;
    let preset = default_presets()
      .into_iter()
      .find(|preset| preset.id == *active && JamSound::from_sound(&preset.settings) == sound)
      .map(|preset| preset.id);
    SharedSound {
      preset,
      sound,
      ..SharedSound::default()
    }
  }

  /// Guest: the command `id` is rejected. The host's effects take over the local preview again.
  fn jam_unpend_sound(&mut self, id: u64) -> Vec<Effect> {
    let Some(jam) = self
      .jam
      .as_mut()
      .filter(|jam| jam.sound_pending == Some(id))
    else {
      return Vec::new();
    };
    jam.sound_pending = None;
    let latest = jam.host.as_ref().map(|view| view.state.sound.clone());
    jam.shared = None;
    let Some(latest) = latest else {
      return Vec::new();
    };
    self.jam_guest_sound(&latest)
  }

  /// Effects first (a track that starts is loaded with the right sound), then playback.
  fn jam_guest_playback(&mut self, mut state: PlaybackState, anchor: Instant) -> Vec<Effect> {
    let stale = self
      .jam
      .as_ref()
      .and_then(|jam| jam.host.as_ref())
      .is_some_and(|view| state.pv < view.state.pv);
    if stale {
      return Vec::new();
    }
    state.sound = state.sound.sanitized();
    // Kept and copied at every state: never raw.
    state.current = state.current.and_then(|current| {
      Some(Current {
        track: current.track.sanitized()?,
        ..current
      })
    });
    let mut effects = self.jam_guest_sound(&state.sound);
    effects.extend(self.jam_guest_mirror(state, anchor));
    effects
  }

  fn jam_guest_mirror(&mut self, state: PlaybackState, anchor: Instant) -> Vec<Effect> {
    let now = Instant::now();
    let Some(jam) = self.jam.as_mut() else {
      return Vec::new();
    };
    let prev = jam.host.as_ref().map(|view| view.state.clone());
    if prev.as_ref().is_some_and(|prev| state.pv < prev.pv) {
      return Vec::new();
    }
    jam.host = Some(HostView {
      state: state.clone(),
      anchor,
    });
    self.player.mirror_shuffle(state.shuffle);
    self.player.repeat = state.repeat;
    let uid = |state: &PlaybackState| state.current.as_ref().and_then(|current| current.uid);
    let Some(prev) = prev.filter(|prev| prev.start == state.start && uid(prev) == uid(&state))
    else {
      return self.jam_guest_start(&state, anchor, now);
    };
    if self.player.loading {
      return Vec::new();
    }
    let expected = self.jam_expected(&state, anchor, now);
    let mut effects = Vec::new();
    let mut sought = false;
    let Some(jam) = self.jam.as_mut() else {
      return effects;
    };
    if state.seek != prev.seek {
      effects.push(Effect::AudioSeek(expected));
      self.playback.position = expected;
      jam.last_correction = Some(now);
      sought = true;
    }
    let local = self.playback.position;
    match (prev.playing, state.playing) {
      (false, true) => {
        if !sought && sync::needs_correction(local, expected, jam.last_correction, now) {
          effects.push(Effect::AudioSeek(expected));
          jam.last_correction = Some(now);
        }
        effects.push(Effect::AudioPlay);
        self.playback.is_playing = true;
        effects.push(self.state_effect(true));
      }
      (true, false) => {
        effects.push(Effect::AudioPause);
        self.playback.is_playing = false;
        let position = Duration::from_millis(state.pos_ms);
        if !sought && local.abs_diff(position) > SEEK_THRESHOLD {
          effects.push(Effect::AudioSeek(position));
          self.playback.position = position;
        }
        effects.push(self.state_effect(false));
      }
      _ => {
        if state.playing
          && self.playback.is_playing
          && !sought
          && sync::needs_correction(local, expected, jam.last_correction, now)
        {
          effects.push(Effect::AudioSeek(expected));
          jam.last_correction = Some(now);
        }
      }
    }
    effects
  }

  /// The host changed track: the guest starts it at the expected position.
  fn jam_guest_start(
    &mut self,
    state: &PlaybackState,
    anchor: Instant,
    now: Instant,
  ) -> Vec<Effect> {
    let current = state.current.as_ref().and_then(|current| {
      current
        .track
        .clone()
        .sanitized()
        .map(|track| (current.uid, track.into_track()))
    });
    let Some((uid, track)) = current else {
      self.player.token += 1;
      self.player.track_gen += 1;
      self.player.loading = false;
      self.player.current = None;
      self.player.index = None;
      self.playback.is_playing = false;
      return vec![Effect::AudioPause, self.state_effect(false)];
    };
    // The hidden extract of a blind test is masked before anything reads it.
    let extract = state
      .current
      .as_ref()
      .and_then(|current| current.blind)
      .filter(|extract| extract.valid());
    let (track, mut effects) = match extract {
      Some(extract) => self.blind_follow(&track, extract),
      None => (track, Vec::new()),
    };
    let index = uid.and_then(|uid| self.jam.as_ref().and_then(|jam| jam.index_of(uid)));
    let duration = track
      .duration
      .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
      .map(Duration::from_secs_f64);
    let expected = sync::expected_position(
      state.pos_ms,
      anchor,
      state.playing,
      now,
      duration,
      state.sound.sound.rate(),
    );
    self.player.play_external(track, index);
    if let Some(jam) = self.jam.as_mut() {
      jam.last_correction = None;
    }
    effects.extend(
      if state.fade && self.player.crossfade > 0 && self.playback.is_playing {
        self.start_current(Some(self.player.crossfade))
      } else {
        self.start_current_at(expected)
      },
    );
    effects
  }

  /// `Position` of the engine on the guest: realigns if the gap exceeds the threshold.
  pub(crate) fn jam_guest_position(&mut self, position: Duration) -> Option<Effect> {
    let now = Instant::now();
    let jam = self
      .jam
      .as_ref()
      .filter(|jam| jam.is_guest() && jam.phase == Phase::Live)?;
    let view = jam.host.as_ref()?;
    if !view.state.playing || !self.playback.is_playing {
      return None;
    }
    let expected = self.jam_expected(&view.state, view.anchor, now);
    if !sync::needs_correction(position, expected, jam.last_correction, now) {
      return None;
    }
    self.jam.as_mut()?.last_correction = Some(now);
    Some(Effect::AudioSeek(expected))
  }

  /// `Loaded` on the guest: aligns on the host's state.
  pub(crate) fn jam_guest_loaded(&mut self) -> Vec<Effect> {
    let now = Instant::now();
    let Some(view) = self
      .jam
      .as_ref()
      .filter(|jam| jam.is_guest())
      .and_then(|jam| jam.host.clone())
    else {
      return Vec::new();
    };
    if !view.state.playing {
      self.playback.is_playing = false;
      return vec![Effect::AudioPause, self.state_effect(false)];
    }
    let expected = self.jam_expected(&view.state, view.anchor, now);
    if sync::needs_correction(self.playback.position, expected, None, now) {
      vec![Effect::AudioSeek(expected)]
    } else {
      Vec::new()
    }
  }
}
