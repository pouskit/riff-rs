//! Playback resume at launch: queue and track in `playback-state.json`, position in `playback-position.json`.
//!
//! Both files live in the data folder (`RIFF_DATA_DIR`, setting `dataDir`). The queue is written only
//! when it changes; the position, small, at most every [`POSITION_EVERY`] during playback, on pause, on
//! seek, on close and at Windows session end. Never during a jam: the jam's queue is not
//! celle de l'utilisateur.

use crate::app::{App, Effect, Message};
use crate::listen_log::OpenListen;
use crate::player::{Asked, NextStep, PlayerState};
use crate::user_data::Track;
use riff_audio::Event as AudioEvent;
use riff_taste::Origin;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

/// Version of both files: another number is not read.
pub const FORMAT: u32 = 1;
pub const STATE_FILE: &str = "playback-state.json";
pub const POSITION_FILE: &str = "playback-position.json";
/// Tracks kept around the current track.
pub const MAX_QUEUE: usize = 1000;
/// Position gap that triggers a write during playback.
pub const POSITION_EVERY: Duration = Duration::from_secs(10);
/// Waits between resolution attempts for the resumed track (network not ready yet): about two minutes in total.
pub const RETRY_DELAYS: [Duration; 6] = [
  Duration::from_secs(3),
  Duration::from_secs(5),
  Duration::from_secs(10),
  Duration::from_secs(15),
  Duration::from_secs(30),
  Duration::from_secs(60),
];
/// Launch without a window: if opening the window has not started the resume after this delay, it starts on its own.
pub const START_FALLBACK: Duration = Duration::from_secs(3);
/// Longest wait for the disk of the resumed track. A silent network share holds the call for some 20 s on Windows,
/// and it is made before the window opens.
const FILE_CHECK_LIMIT: Duration = Duration::from_millis(500);
/// Free keys of [`Track`] useful for re-reading and display; the others are not kept.
const KEPT_EXTRA: [&str; 12] = [
  crate::user_data::CHOSEN_VIDEO,
  "filePath",
  "localThumbnail",
  "image",
  "artworkUrl",
  "isExplicit",
  "explicit",
  "explicit_lyrics",
  "badges",
  "no",
  "durationMs",
  "subtitle",
];

/// Contenu de `playback-state.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeState {
  pub version: u32,
  #[serde(default)]
  pub queue: Vec<Track>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub index: Option<usize>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub current: Option<Track>,
  #[serde(default)]
  pub shuffle: bool,
  /// In shuffle, the original order of `queue`, numbered from 0.
  #[serde(
    default,
    skip_serializing_if = "Vec::is_empty",
    deserialize_with = "or_default"
  )]
  pub ranks: Vec<u32>,
  /// Tracks added by hand still waiting after the current one.
  #[serde(default, deserialize_with = "or_default")]
  pub manual: usize,
  /// [`PlayerState::scope`].
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub scope: Option<String>,
  #[serde(default)]
  pub radio: bool,
  #[serde(default)]
  pub my_wave: bool,
  /// [`PlayerState::radio_seed`]. The continuation is not saved: it expires.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub radio_seed: Option<Track>,
  /// What the places of `queue` were asked for, as runs of (origin, picked, count). Empty: a list, nothing picked.
  #[serde(
    default,
    skip_serializing_if = "Vec::is_empty",
    deserialize_with = "or_default"
  )]
  pub asked: Vec<(Origin, bool, usize)>,
  /// [`PlayerState::asked`], origin and picked.
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    deserialize_with = "or_default"
  )]
  pub current_asked: Option<(Origin, bool)>,
  /// [`PlayerState::radio_origin`].
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    deserialize_with = "or_default"
  )]
  pub radio_origin: Option<Origin>,
  /// [`PlayerState::private`].
  #[serde(
    default,
    skip_serializing_if = "std::ops::Not::not",
    deserialize_with = "or_default"
  )]
  pub private: bool,
}

/// The places `start..end` as runs, nothing for the default one alone.
fn asked_runs(player: &PlayerState, start: usize, end: usize) -> Vec<(Origin, bool, usize)> {
  let mut runs: Vec<(Origin, bool, usize)> = Vec::new();
  for Asked { origin, picked } in player.asked_places(start, end) {
    match runs.last_mut() {
      Some(run) if run.0 == origin && run.1 == picked => run.2 += 1,
      _ => runs.push((origin, picked, 1)),
    }
  }
  match runs.as_slice() {
    [(Origin::List, false, _)] => Vec::new(),
    _ => runs,
  }
}

/// A value that does not fit its field costs only that field, not the whole file.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
  D: serde::Deserializer<'de>,
  T: DeserializeOwned + Default,
{
  let value = Value::deserialize(deserializer)?;
  Ok(serde_json::from_value(value).unwrap_or_default())
}

/// Content of `playback-position.json`: the position only applies to this track (canonical ID).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumePosition {
  pub version: u32,
  pub track: String,
  pub position_ms: u64,
  /// The listen heard now, for a stop that closes nothing.
  #[serde(
    default,
    skip_serializing_if = "Option::is_none",
    deserialize_with = "or_default"
  )]
  pub open: Option<OpenListen>,
}

impl ResumePosition {
  #[must_use]
  pub fn new(track: String, at: Duration) -> Self {
    Self {
      version: FORMAT,
      track,
      position_ms: u64::try_from(at.as_millis()).unwrap_or(u64::MAX),
      open: None,
    }
  }
}

/// Track reduced to the fields useful for re-reading: no dates, no unknown free keys.
fn slim(track: &Track) -> Track {
  Track {
    id: track.id.clone(),
    title: track.title.clone(),
    artist: track.artist.clone(),
    album: track.album.clone(),
    duration: track.duration,
    thumbnail: track.thumbnail.clone(),
    cover: track.cover.clone(),
    url: track.url.clone(),
    platform: track.platform.clone(),
    path: track.path.clone(),
    search_query: track.search_query.clone(),
    added_at: None,
    played_at: None,
    is_cached: track.is_cached,
    like_source: None,
    jam_video: None,
    extra: track
      .extra
      .iter()
      .filter(|(key, _)| KEPT_EXTRA.contains(&key.as_str()))
      .map(|(key, value)| (key.clone(), value.clone()))
      .collect::<Map<String, Value>>(),
  }
}

/// Bounds of the saved part of the queue: at most [`MAX_QUEUE`] tracks around the current track.
fn window(player: &PlayerState) -> (usize, usize) {
  let len = player.queue.len();
  let start = player
    .index
    .map_or(0, |index| index.saturating_sub(MAX_QUEUE / 4))
    .min(len.saturating_sub(MAX_QUEUE));
  (start, (start + MAX_QUEUE).min(len))
}

/// State to save: at most [`MAX_QUEUE`] tracks, taken around the current track.
#[must_use]
pub fn capture(player: &PlayerState) -> ResumeState {
  let (start, end) = window(player);
  ResumeState {
    version: FORMAT,
    queue: player.queue[start..end].iter().map(slim).collect(),
    index: player
      .index
      .filter(|index| (start..end).contains(index))
      .map(|index| index - start),
    current: player.current.as_ref().map(slim),
    shuffle: player.shuffle,
    ranks: if player.shuffle {
      player.saved_ranks(start, end)
    } else {
      Vec::new()
    },
    manual: player
      .pending_manual()
      .min(end.saturating_sub(player.index.map_or(0, |index| index + 1))),
    scope: player.scope.clone(),
    radio: player.radio,
    my_wave: player.my_wave,
    radio_seed: player
      .radio
      .then(|| player.radio_seed.as_ref().map(slim))
      .flatten(),
    asked: asked_runs(player, start, end),
    current_asked: (player.asked != Asked::default())
      .then_some((player.asked.origin, player.asked.picked)),
    radio_origin: (player.radio && player.radio_origin != Origin::Radio)
      .then_some(player.radio_origin),
    private: player.private,
  }
}

fn hash_track(track: &Track, hasher: &mut impl Hasher) {
  track.id.hash(hasher);
  track.title.hash(hasher);
  track.artist.hash(hasher);
  track.url.hash(hasher);
  track.platform.hash(hasher);
  track.path.hash(hasher);
}

/// Fingerprint of what [`capture`] saves (same window, so bounded cost): a write only when it
/// changes. Nothing to resume: zero.
fn signature(player: &PlayerState) -> u64 {
  if player.queue.is_empty() && player.current.is_none() {
    return 0;
  }
  let mut hasher = std::collections::hash_map::DefaultHasher::new();
  player.index.hash(&mut hasher);
  player.shuffle.hash(&mut hasher);
  player.scope.hash(&mut hasher);
  player.radio.hash(&mut hasher);
  player.my_wave.hash(&mut hasher);
  if let Some(seed) = player.radio_seed.as_ref().filter(|_| player.radio) {
    hash_track(seed, &mut hasher);
  }
  player.current.is_some().hash(&mut hasher);
  if let Some(current) = &player.current {
    hash_track(current, &mut hasher);
  }
  let (start, end) = window(player);
  start.hash(&mut hasher);
  player.queue[start..end].len().hash(&mut hasher);
  for track in &player.queue[start..end] {
    hash_track(track, &mut hasher);
  }
  if player.shuffle {
    for rank in player.ranks(start, end) {
      rank.hash(&mut hasher);
    }
  }
  player.pending_manual().hash(&mut hasher);
  for asked in player.asked_places(start, end) {
    asked.hash(&mut hasher);
  }
  player.asked.hash(&mut hasher);
  player.radio_origin.hash(&mut hasher);
  player.private.hash(&mut hasher);
  hasher.finish()
}

/// State read at launch.
#[derive(Debug, Clone, PartialEq)]
pub struct Restore {
  pub state: ResumeState,
  /// Saved position for the current track; zero if it is absent or belongs to another track.
  pub position: Duration,
  /// The current track is a missing local file.
  pub missing: bool,
}

/// File of version [`FORMAT`]. Missing, unreadable or of another format: `None`, logged unless it is missing.
fn read_versioned<T: DeserializeOwned>(path: &Path) -> Option<T> {
  let name = path
    .file_name()
    .and_then(|name| name.to_str())
    .unwrap_or("");
  let raw = match fs::read(path) {
    Ok(raw) => raw,
    Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
    Err(err) => {
      tracing::warn!(error = %err, file = name, "reading the playback state");
      return None;
    }
  };
  let value: Value = serde_json::from_slice(&raw)
    .inspect_err(|err| tracing::warn!(error = %err, file = name, "unreadable playback state"))
    .ok()?;
  let version = value.get("version").and_then(Value::as_u64);
  if version != Some(u64::from(FORMAT)) {
    tracing::warn!(?version, file = name, "playback state of an unknown format");
    return None;
  }
  serde_json::from_value(value)
    .inspect_err(|err| tracing::warn!(error = %err, file = name, "unreadable playback state"))
    .ok()
}

/// Answer of `check`, made on its own thread; `None` past `limit`.
fn answer_within<T: Send + 'static>(
  limit: Duration,
  check: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
  let (answer, asked) = mpsc::channel();
  thread::Builder::new()
    .name("riff-file-check".into())
    .spawn(move || {
      let _ = answer.send(check());
    })
    .ok()?;
  asked.recv_timeout(limit).ok()
}

/// Reads the state saved in `dir`. `platform`: default platform of the canonical IDs.
#[must_use]
pub fn load(dir: &Path, platform: &str) -> Option<Restore> {
  let mut state: ResumeState = read_versioned(&dir.join(STATE_FILE))?;
  state.queue.truncate(MAX_QUEUE);
  state.index = state.index.filter(|&index| index < state.queue.len());
  let position = state
    .current
    .as_ref()
    .and_then(|current| {
      let saved: ResumePosition = read_versioned(&dir.join(POSITION_FILE))?;
      // A position written before the shared YouTube identity carries a `youtube:` key.
      (crate::user_data::normalize_key(&saved.track) == current.canonical_id(platform))
        .then(|| Duration::from_millis(saved.position_ms))
    })
    .unwrap_or_default();
  let missing = state.current.as_ref().is_some_and(|track| {
    // A disk too slow to answer is not a missing file: playback tries it, off this thread.
    track.is_local()
      && crate::stream::local_path(track).is_none_or(|path| {
        answer_within(FILE_CHECK_LIMIT, move || !path.is_file()).unwrap_or(false)
      })
  });
  Some(Restore {
    state,
    position,
    missing,
  })
}

/// The listen the last session left open in `dir`.
#[must_use]
pub fn open_listen(dir: &Path) -> Option<OpenListen> {
  read_versioned::<ResumePosition>(&dir.join(POSITION_FILE))?.open
}

/// Empties the open listen of the position file: the one that started at `start`, or whatever it is.
pub fn drop_open(dir: &Path, start: Option<i64>) {
  let _io = KEEPER.get().map(|keeper| lock(&keeper.io));
  let path = dir.join(POSITION_FILE);
  let Some(mut position) = read_versioned::<ResumePosition>(&path) else {
    return;
  };
  let meant = position
    .open
    .as_ref()
    .is_some_and(|open| start.is_none_or(|start| start == open.start_ms));
  if meant {
    position.open = None;
    if let Err(err) = write_json(&path, &position) {
      tracing::warn!(error = %err, "writing the playback state");
    }
  }
}

/// Writes `value` without ever leaving a half-written file.
fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
  riff_core::persist::write_atomic(path, &serde_json::to_vec(value)?)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
  mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct Latest {
  state: Option<Arc<ResumeState>>,
  state_generation: u64,
  state_written: u64,
  position: Option<ResumePosition>,
  position_written: Option<ResumePosition>,
}

/// Last wanted state and last written state: the Windows session-end write and the close write
/// only write what changed.
#[derive(Debug)]
pub struct Keeper {
  /// `None`: the current data folder, reread on each write.
  dir: Option<PathBuf>,
  latest: Mutex<Latest>,
  /// One write at a time: the session end may overlap a write in progress.
  io: Mutex<()>,
}

impl Keeper {
  #[must_use]
  pub fn new(dir: Option<PathBuf>) -> Self {
    Self {
      dir,
      latest: Mutex::default(),
      io: Mutex::new(()),
    }
  }

  pub fn set_state(&self, state: ResumeState) {
    let mut latest = lock(&self.latest);
    latest.state = Some(Arc::new(state));
    latest.state_generation += 1;
  }

  pub fn set_position(&self, position: ResumePosition) {
    lock(&self.latest).position = Some(position);
  }

  /// Playback position of the already known track, without writing.
  pub fn note_position(&self, at: Duration) {
    if let Some(position) = lock(&self.latest).position.as_mut() {
      position.position_ms = u64::try_from(at.as_millis()).unwrap_or(u64::MAX);
    }
  }

  /// Writes what changed since the last write.
  ///
  /// # Errors
  /// File system error.
  pub fn write(&self) -> io::Result<()> {
    let _io = lock(&self.io);
    let (state, generation, position) = {
      let latest = lock(&self.latest);
      let state = latest
        .state
        .clone()
        .filter(|_| latest.state_generation != latest.state_written);
      let position = latest
        .position
        .clone()
        .filter(|position| latest.position_written.as_ref() != Some(position));
      (state, latest.state_generation, position)
    };
    if state.is_none() && position.is_none() {
      return Ok(());
    }
    let dir = self
      .dir
      .clone()
      .unwrap_or_else(riff_core::paths::resolve_data_dir);
    if let Some(state) = state {
      write_json(&dir.join(STATE_FILE), &*state)?;
      lock(&self.latest).state_written = generation;
    }
    if let Some(position) = position {
      write_json(&dir.join(POSITION_FILE), &position)?;
      lock(&self.latest).position_written = Some(position);
    }
    Ok(())
  }
}

static KEEPER: OnceLock<Keeper> = OnceLock::new();

/// Enables saving for this process (never during a measurement).
pub fn install() {
  let _ = KEEPER.set(Keeper::new(None));
}

#[must_use]
pub fn installed() -> bool {
  KEEPER.get().is_some()
}

pub fn set_state(state: ResumeState) {
  if let Some(keeper) = KEEPER.get() {
    keeper.set_state(state);
  }
}

pub fn set_position(position: ResumePosition) {
  if let Some(keeper) = KEEPER.get() {
    keeper.set_position(position);
  }
}

pub fn note_position(at: Duration) {
  if let Some(keeper) = KEEPER.get() {
    keeper.note_position(at);
  }
}

/// Synchronous write: off the UI thread, except on close and session end.
pub fn flush() {
  if let Some(keeper) = KEEPER.get()
    && let Err(err) = keeper.write()
  {
    tracing::warn!(error = %err, "writing the playback state");
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pending {
  at: Duration,
  attempts: usize,
}

/// Tracking of the saved state, on the [`App`] side.
#[derive(Debug, Clone)]
pub struct ResumeTracker {
  /// Fingerprint of the last saved queue; initially, that of an empty player: nothing is written without playback.
  saved: Option<u64>,
  /// Player token at the last fingerprint computation.
  token: u64,
  /// Token and position of the last saved position.
  position: Option<(u64, Duration)>,
  was_playing: bool,
  /// The last saved position carries an open listen.
  open_saved: bool,
  /// Position to restart the restored track at, until the resume has started.
  armed: Option<Duration>,
  missing: bool,
  /// Resume started, waiting for the stream to load.
  pending: Option<Pending>,
  /// The startup held until the window opens (proxy, device, resume) has been released.
  pub startup_done: bool,
}

impl Default for ResumeTracker {
  fn default() -> Self {
    Self {
      saved: Some(0),
      token: 0,
      position: None,
      was_playing: false,
      open_saved: false,
      armed: None,
      missing: false,
      pending: None,
      startup_done: false,
    }
  }
}

/// What a message requires the resume tracker to watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Watch {
  /// Frequent message that changes the queue only with a new token: the fingerprint is recomputed only then.
  light: bool,
  /// Engine position.
  tick: bool,
}

impl Watch {
  #[must_use]
  pub fn of(message: &Message) -> Self {
    Self {
      light: matches!(message, Message::Audio(_)),
      tick: matches!(message, Message::Audio(AudioEvent::Position(_))),
    }
  }
}

impl App {
  /// Restores the saved queue, place, shuffle and scope. `start` arms the track restart.
  pub fn restore_playback(&mut self, saved: Restore, start: bool) {
    let Restore {
      state,
      position,
      missing,
    } = saved;
    self.player.restore(state.queue, state.index, state.current);
    let mixed = self
      .player
      .restore_order(state.shuffle, &state.ranks, state.manual);
    self.player.scope = state.scope;
    self.player.radio = state.radio;
    self.player.my_wave = state.my_wave;
    self.player.radio_seed = state.radio_seed.filter(|_| state.radio);
    self.player.radio_origin = state.radio_origin.unwrap_or(Origin::Radio);
    // A count that does not cover the queue would give places the origin of others.
    let counted = state
      .asked
      .iter()
      .try_fold(0_usize, |sum, run| sum.checked_add(run.2));
    if counted == Some(self.player.queue.len()) {
      self.player.restore_asked(
        state.asked.iter().flat_map(|&(origin, picked, count)| {
          std::iter::repeat_n(Asked { origin, picked }, count)
        }),
      );
    }
    self.player.private = state.private;
    self.player.asked = state
      .current_asked
      .map_or_else(Asked::default, |(origin, picked)| Asked { origin, picked });
    self.player.radio_continuation = None;
    // Mixed again: to be written, or the next launch would mix it differently.
    self.resume.saved = (!mixed).then(|| signature(&self.player));
    self.resume.token = self.player.token;
    self.resume.missing = missing;
    self.resume.armed = (start && self.player.current.is_some()).then_some(position);
  }

  /// Takes the player state as already saved (player prepared without going through `update`).
  pub fn mark_resume_saved(&mut self) {
    self.resume.saved = Some(signature(&self.player));
    self.resume.token = self.player.token;
  }

  /// The state can follow playback: outside a jam, outside the import screen, track loaded.
  #[must_use]
  pub fn resume_live(&self) -> bool {
    self.jam.is_none()
      && !self.import_waiting()
      && !self.player.loading
      && self.player.current.is_some()
  }

  /// Restarts the restored track, once: when the window opens, or alone if the window does not open.
  pub(crate) fn resume_start(&mut self) -> Vec<Effect> {
    let Some(at) = self.resume.armed.take() else {
      return Vec::new();
    };
    let Some(track) = self.player.current.clone() else {
      return Vec::new();
    };
    if self.jam.is_some() || self.import_waiting() {
      return Vec::new();
    }
    let mut effects = vec![Effect::AudioMix(self.data.volume, self.data.muted)];
    let missing = self.resume.missing;
    if missing || self.data.is_blocked(&track) {
      // Like `next`: a blocked track or a missing file is skipped.
      tracing::info!(missing, "resume: track unavailable, skipping to next");
      let platform = self.platform();
      let data = &self.data;
      let unusable = |candidate: &Track| {
        data.is_blocked(candidate) || (missing && candidate.is_same(&track, &platform))
      };
      match self.player.advance(&unusable) {
        NextStep::Play(next) if !unusable(&next) => effects.extend(self.start_current(None)),
        _ => {
          self.player.loading = false;
          self.playback.is_playing = false;
        }
      }
      return effects;
    }
    self.player.restart_current();
    // Normal stream resolution (never a saved stream URL), then playback at the saved position.
    effects.extend(self.start_current_at(at));
    // Resumed past the threshold: this listen was counted by the session that started it.
    let threshold = crate::listen_stats::Listen::threshold(self.duration_secs());
    if at.as_secs_f64() >= threshold
      && let Some(listen) = &mut self.listen
    {
      listen.done = true;
      listen.counted = true;
    }
    if !track.is_local() {
      self.resume.pending = Some(Pending { at, attempts: 0 });
    }
    effects
  }

  /// Where playback is, or will restart if the resume has not run.
  pub(crate) fn resume_position(&self) -> Duration {
    self.resume.armed.unwrap_or(self.playback.position)
  }

  /// The track, not loaded, restarts at `at` on the next play.
  pub(crate) fn resume_arm(&mut self, at: Duration) {
    self.resume.armed = Some(at);
    self.resume.missing = false;
    // What is on disk already stands for this: giving the track back writes nothing.
    self.resume.was_playing = false;
    self.resume.position = Some((self.player.token, at));
  }

  pub(crate) const fn resume_armed(&self) -> bool {
    self.resume.armed.is_some()
  }

  /// Any other playback replaces the pending resume.
  pub(crate) fn resume_cancel(&mut self) {
    self.resume.armed = None;
    self.resume.pending = None;
  }

  pub(crate) fn resume_loaded(&mut self) {
    self.resume.pending = None;
  }

  /// Resolution of the resumed track failed: retry later, as long as attempts remain.
  pub(crate) fn resume_failed(&mut self) -> Option<Vec<Effect>> {
    let pending = self.resume.pending.as_mut()?;
    let Some(&delay) = RETRY_DELAYS.get(pending.attempts) else {
      tracing::warn!(attempts = pending.attempts, "reprise : abandon");
      self.resume.pending = None;
      return None;
    };
    pending.attempts += 1;
    // The track stays loading during the wait: the resume has not failed, it is in progress.
    self.player.loading = true;
    tracing::warn!(
      attempt = pending.attempts,
      delay_s = delay.as_secs(),
      "reprise : nouvel essai plus tard"
    );
    Some(vec![Effect::ResumeRetry(self.player.token, delay)])
  }

  /// Retries the resume, if nothing else was played in the meantime.
  pub(crate) fn resume_retry(&mut self, token: u64) -> Vec<Effect> {
    let Some(pending) = self.resume.pending.filter(|_| token == self.player.token) else {
      return Vec::new();
    };
    let Some(track) = self.player.current.clone() else {
      return Vec::new();
    };
    // New token, but no history, lyrics or cover: only stream resolution restarts.
    self.player.restart_current();
    vec![self.resolve_effect(&track, pending.at, None, false)]
  }

  /// Writes requested by the message that was just applied.
  pub(crate) fn resume_after(&mut self, watch: Watch, effects: &[Effect]) -> Vec<Effect> {
    // What is on disk during a blind test stays what was there before it.
    if self.jam.is_some() || self.import_waiting() || self.blind_active() {
      return Vec::new();
    }
    let mut saves = Vec::new();
    let token = self.player.token;
    if !watch.light || token != self.resume.token {
      self.resume.token = token;
      let signature = signature(&self.player);
      if self.resume.saved != Some(signature) {
        self.resume.saved = Some(signature);
        saves.push(Effect::SaveResume(Box::new(capture(&self.player))));
      }
    }
    if !self.resume_live() {
      return saves;
    }
    // A seek applies to its target: the engine has not yet reported the new position.
    let seek = effects.iter().rev().find_map(|effect| match effect {
      Effect::AudioSeek(to) => Some(*to),
      _ => None,
    });
    let seeked = seek.is_some();
    let at = seek.unwrap_or(self.playback.position);
    let paused = std::mem::replace(&mut self.resume.was_playing, self.playback.is_playing)
      && !self.playback.is_playing;
    // During playback, a seek does not write: the next tick does it at the `POSITION_EVERY` rate
    // (held arrow key, clip loop). When paused, the exact position is written right away.
    let due = match self.resume.position {
      Some((saved, last)) if saved == token => {
        (watch.tick && at.abs_diff(last) >= POSITION_EVERY)
          || ((paused || (seeked && !self.playback.is_playing)) && at != last)
      }
      _ => watch.tick,
    };
    // A listen that was closed or forgotten leaves the file without waiting for the position to move.
    let closed = self.resume.open_saved && !self.sounding();
    if (due || closed)
      && let Some(save) = self.position_save(at)
    {
      self.resume.position = Some((token, at));
      saves.push(save);
    }
    saves
  }

  /// The position write of the current track at `at`, with the listen still open.
  fn position_save(&mut self, at: Duration) -> Option<Effect> {
    let track = self.player.current.as_ref()?;
    let mut position = ResumePosition::new(track.canonical_id(&self.data.platform), at);
    position.open = self.open_listen();
    self.resume.open_saved = position.open.is_some();
    Some(Effect::SaveResumePosition(position))
  }

  /// At close, the open listen leaves the position file before the window goes.
  pub(crate) fn forget_open_listen(&mut self) -> Option<Effect> {
    if !self.resume.open_saved || self.jam.is_some() || self.blind_active() {
      return None;
    }
    self.position_save(self.resume_position())
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::i18n::I18n;
  use crate::player::Asked;
  use crate::settings::NativeSettings;
  use crate::test_temp::TempDir;
  use crate::ui::PlayerMessage;
  use crate::user_data::UserData;
  use crate::window::PersistedWindowState;
  use riff_audio::Source;
  use riff_taste::Origin;
  use serde_json::json;

  fn track(id: &str) -> Track {
    Track {
      id: Some(id.to_string()),
      title: Some(format!("Track {id}")),
      artist: Some(format!("Artist {id}")),
      duration: Some(200.0),
      url: Some(format!("https://exemple.org/{id}")),
      platform: Some("ytmusic".to_string()),
      ..Track::default()
    }
  }

  fn tracks(ids: &[&str]) -> Vec<Track> {
    ids.iter().map(|id| track(id)).collect()
  }

  fn app() -> App {
    App::new(
      PersistedWindowState::default(),
      NativeSettings::default(),
      I18n::default(),
    )
    .with_data(UserData {
      autoplay: false,
      ..UserData::default()
    })
  }

  fn state(ids: &[&str], index: usize) -> ResumeState {
    let queue = tracks(ids);
    ResumeState {
      version: FORMAT,
      current: queue.get(index).cloned(),
      queue,
      index: Some(index),
      shuffle: true,
      ranks: Vec::new(),
      manual: 0,
      scope: Some("pl:abc".to_string()),
      radio: false,
      my_wave: false,
      radio_seed: None,
      asked: Vec::new(),
      current_asked: None,
      radio_origin: None,
      private: false,
    }
  }

  fn restore(state: ResumeState, position: Duration) -> Restore {
    Restore {
      state,
      position,
      missing: false,
    }
  }

  fn resolve_of(effects: &[Effect]) -> Option<(u64, Duration, Box<Track>)> {
    effects.iter().find_map(|effect| match effect {
      Effect::ResolveTrack {
        token,
        start,
        track,
        options,
        ..
      } => {
        assert!(!options.force_yt_dlp);
        Some((*token, *start, track.clone()))
      }
      _ => None,
    })
  }

  fn saves(effects: &[Effect]) -> (usize, usize) {
    let state = effects
      .iter()
      .filter(|effect| matches!(effect, Effect::SaveResume(_)))
      .count();
    let position = effects
      .iter()
      .filter(|effect| matches!(effect, Effect::SaveResumePosition(_)))
      .count();
    (state, position)
  }

  fn position(app: &mut App, secs: u64) -> Vec<Effect> {
    app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
      secs,
    ))))
  }

  /// Track `ids[at]` started then loaded: the queue is written once.
  fn playing(ids: &[&str], at: usize) -> App {
    let mut app = app();
    let list = tracks(ids);
    app.player.play_list(list[at].clone(), list, at, "ytmusic");
    app.start_current(None);
    let effects = app.update(Message::Audio(AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 44_100,
    }));
    assert_eq!(saves(&effects), (1, 0));
    app
  }

  #[test]
  fn the_state_survives_a_round_trip_through_the_files() {
    let dir = TempDir::new("resume-round-trip");
    let keeper = Keeper::new(Some(dir.to_path_buf()));
    let mut saved = state(&["a", "b", "c"], 1);
    saved.queue[0]
      .extra
      .insert("localThumbnail".into(), json!("x.jpg"));
    keeper.set_state(saved.clone());
    keeper.set_position(ResumePosition::new(
      track("b").canonical_id("ytmusic"),
      Duration::from_millis(42_500),
    ));
    keeper.write().unwrap();
    let loaded = load(&dir, "ytmusic").unwrap();
    assert_eq!(loaded.state, saved);
    assert_eq!(loaded.position, Duration::from_millis(42_500));
    assert!(!loaded.missing);
    let raw: Value = serde_json::from_slice(&fs::read(dir.join(STATE_FILE)).unwrap()).unwrap();
    assert_eq!(raw["version"], 1);
    assert_eq!(raw["scope"], "pl:abc");
    assert!(!dir.join(format!("{STATE_FILE}.0.tmp")).exists());
  }

  const EIGHT: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];

  fn ids(app: &App) -> Vec<String> {
    app
      .player
      .queue
      .iter()
      .filter_map(|track| track.id.clone())
      .collect()
  }

  fn reload(dir: &Path, json: &Value) -> App {
    fs::write(dir.join(STATE_FILE), serde_json::to_vec(json).unwrap()).unwrap();
    let mut app = app();
    app.restore_playback(load(dir, "ytmusic").expect("readable"), false);
    app
  }

  #[test]
  fn a_mixed_queue_resumes_in_the_same_order_and_unshuffles_to_the_original_one() {
    let dir = TempDir::new("resume-shuffled");
    let mut before = playing(&EIGHT, 2);
    before.player.set_shuffle(true);
    before.player.enqueue(tracks(&["q", "r"]));
    let saved = serde_json::to_value(capture(&before.player)).unwrap();
    let mut after = reload(&dir, &saved);
    assert_eq!(ids(&after), ids(&before));
    assert_eq!(after.player.index, before.player.index);
    assert_eq!(after.player.pending_manual(), 2);
    assert_eq!(signature(&after.player), signature(&before.player));
    after.player.set_shuffle(false);
    assert_eq!(
      ids(&after),
      ["a", "b", "c", "q", "r", "d", "e", "f", "g", "h"]
    );
  }

  #[test]
  fn an_old_file_reads_and_its_shuffled_queue_is_mixed_after_the_current_track() {
    let dir = TempDir::new("resume-old-file");
    // Twenty tracks after the current one: chance cannot leave them in order.
    const LONG: [&str; 23] = [
      "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
      "s", "t", "u", "v", "w",
    ];
    let old = json!({
      "version": 1,
      "queue": tracks(&LONG),
      "index": 2,
      "current": track("c"),
      "shuffle": true,
    });
    let mut app = reload(&dir, &old);
    assert_eq!(ids(&app)[..3], ["a", "b", "c"]);
    assert_ne!(ids(&app)[3..], LONG[3..]);
    assert_eq!(app.player.index, Some(2));
    assert_eq!(app.resume.saved, None, "the mix is still to be written");
    app.player.set_shuffle(false);
    assert_eq!(ids(&app), LONG);
  }

  #[test]
  fn additions_beyond_the_saved_window_are_counted_up_to_its_end() {
    let dir = TempDir::new("resume-many-additions");
    let mut player = PlayerState::new(1);
    let list = tracks(&["a", "b"]);
    player.play_list(list[0].clone(), list, 0, "ytmusic");
    player.enqueue(vec![track("q"); MAX_QUEUE + 5]);
    let saved = serde_json::to_value(capture(&player)).unwrap();
    assert_eq!(reload(&dir, &saved).player.pending_manual(), MAX_QUEUE - 1);
  }

  #[test]
  fn a_plain_queue_saves_no_rank() {
    let saved = serde_json::to_value(capture(&playing(&["a", "b"], 0).player)).unwrap();
    assert!(saved.get("ranks").is_none());
    assert_eq!(saved["manual"], 0);
  }

  #[test]
  fn hostile_ranks_and_counts_are_ignored_and_the_queue_is_kept() {
    let dir = TempDir::new("resume-hostile");
    for (ranks, manual) in [
      (json!([0, 1]), json!(9)),
      (json!([0, 0, 1, 2]), json!(u64::MAX)),
      (json!([0, 1, 2, 4_000_000_000_u64]), json!(-1)),
      (json!([0, 1, 2, u64::MAX]), json!("two")),
      (json!([-1, 1, 2, 3]), json!(1.5)),
      (json!("ranks"), json!(null)),
      (json!({ "a": 1 }), json!([1])),
      (json!([0, 1, 2, 3, 4, 5]), json!(4)),
    ] {
      let file = json!({
        "version": 1,
        "queue": tracks(&["a", "b", "c", "d"]),
        "index": 0,
        "current": track("a"),
        "shuffle": true,
        "ranks": ranks,
        "manual": manual,
      });
      let mut app = reload(&dir, &file);
      assert_eq!(app.player.pending_manual(), 0, "{file}");
      let mut all = ids(&app);
      all.sort();
      assert_eq!(all, ["a", "b", "c", "d"], "{file}");
      app.player.set_shuffle(false);
      assert_eq!(
        ids(&app),
        ["a", "b", "c", "d"],
        "the order of the file: {file}"
      );
    }
  }

  #[test]
  fn a_position_of_another_track_is_not_used() {
    let dir = TempDir::new("resume-other-track");
    let keeper = Keeper::new(Some(dir.to_path_buf()));
    keeper.set_state(state(&["a", "b"], 0));
    keeper.set_position(ResumePosition::new(
      track("b").canonical_id("ytmusic"),
      Duration::from_secs(30),
    ));
    keeper.write().unwrap();
    assert_eq!(load(&dir, "ytmusic").unwrap().position, Duration::ZERO);
  }

  #[test]
  fn a_position_saved_under_a_youtube_key_still_applies() {
    const VIDEO: &str = "dQw4w9WgXcQ";
    for platform in ["ytmusic", "youtube"] {
      let dir = TempDir::new("resume-youtube-key");
      let keeper = Keeper::new(Some(dir.to_path_buf()));
      let mut saved = state(&[VIDEO], 0);
      for track in saved.queue.iter_mut().chain(saved.current.iter_mut()) {
        track.platform = Some(platform.to_string());
      }
      keeper.set_state(saved);
      keeper.set_position(ResumePosition::new(
        format!("youtube:{VIDEO}"),
        Duration::from_secs(30),
      ));
      keeper.write().unwrap();
      assert_eq!(
        load(&dir, "ytmusic").unwrap().position,
        Duration::from_secs(30),
        "{platform}"
      );
    }
  }

  #[test]
  fn a_missing_corrupt_or_unknown_file_restores_nothing() {
    let dir = TempDir::new("resume-corrupt");
    assert!(load(&dir, "ytmusic").is_none());
    fs::write(dir.join(STATE_FILE), "{\"version\":1,\"queue\":").unwrap();
    assert!(load(&dir, "ytmusic").is_none());
    fs::write(dir.join(STATE_FILE), "{\"version\":2,\"queue\":[]}").unwrap();
    assert!(load(&dir, "ytmusic").is_none());
    fs::write(dir.join(STATE_FILE), "{\"queue\":[]}").unwrap();
    assert!(load(&dir, "ytmusic").is_none());
    fs::write(dir.join(STATE_FILE), "[1, 2]").unwrap();
    assert!(load(&dir, "ytmusic").is_none());
    fs::write(dir.join(STATE_FILE), "{\"version\":1,\"index\":9}").unwrap();
    fs::write(dir.join(POSITION_FILE), "garbage").unwrap();
    let loaded = load(&dir, "ytmusic").unwrap();
    assert_eq!(loaded.state.index, None);
    assert_eq!(loaded.position, Duration::ZERO);
  }

  #[test]
  fn the_radio_seed_survives_the_files_and_old_files_without_it_load() {
    let dir = TempDir::new("resume-radio-seed");
    let keeper = Keeper::new(Some(dir.to_path_buf()));
    let mut saved = state(&["a", "b"], 0);
    saved.radio = true;
    saved.radio_seed = Some(slim(&track("seed")));
    keeper.set_state(saved.clone());
    keeper.write().unwrap();
    assert_eq!(load(&dir, "ytmusic").unwrap().state, saved);
    fs::write(
      dir.join(STATE_FILE),
      r#"{"version":1,"queue":[],"radio":true}"#,
    )
    .unwrap();
    let old = load(&dir, "ytmusic").unwrap().state;
    assert!(old.radio && old.radio_seed.is_none());
  }

  #[test]
  fn a_restored_track_radio_refills_through_the_radio_route_from_its_seed() {
    let mut app = app();
    let mut saved = state(&["a", "b", "c"], 1);
    saved.radio = true;
    saved.radio_seed = Some(track("SXoQHp2cQQc"));
    app.restore_playback(restore(saved, Duration::ZERO), false);
    assert_eq!(app.player.radio_seed, Some(track("SXoQHp2cQQc")));
    assert_eq!(app.player.radio_continuation, None);
    let effects = app.update(Message::Player(PlayerMessage::Next));
    let request = effects.iter().find_map(|effect| match effect {
      Effect::CoreJson { path, body, .. } if path.contains("radio") || path.contains("vibe") => {
        Some((*path, body.clone().unwrap_or_default()))
      }
      _ => None,
    });
    let (path, body) = request.expect("refill request");
    assert_eq!(path, "/api/radio");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["videoId"], "SXoQHp2cQQc");
    assert!(body.get("continuation").is_none());
  }

  #[test]
  fn a_radio_seed_without_a_radio_is_not_restored_and_not_saved() {
    let mut app = app();
    let mut saved = state(&["a", "b"], 0);
    saved.radio_seed = Some(track("seed"));
    app.restore_playback(restore(saved, Duration::ZERO), false);
    assert_eq!(app.player.radio_seed, None);
    app.player.radio_seed = Some(track("seed"));
    assert_eq!(capture(&app.player).radio_seed, None);
  }

  #[test]
  fn a_new_radio_seed_changes_the_saved_fingerprint() {
    let mut app = playing(&["a", "b"], 0);
    app.player.radio = true;
    let before = signature(&app.player);
    app.player.radio_seed = Some(track("seed"));
    assert_ne!(signature(&app.player), before);
  }

  #[test]
  fn a_disk_that_does_not_answer_is_not_waited_for() {
    let started = std::time::Instant::now();
    let slow = answer_within(Duration::from_millis(50), || {
      thread::sleep(Duration::from_secs(2));
      true
    });
    assert_eq!(slow, None);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(answer_within(Duration::from_secs(5), || 7), Some(7));
  }

  #[test]
  fn an_absent_local_file_is_flagged() {
    let dir = TempDir::new("resume-local");
    let local = Track {
      platform: Some("local".into()),
      path: Some(dir.join("absent.mp3").to_string_lossy().into_owned()),
      ..track("l")
    };
    let keeper = Keeper::new(Some(dir.to_path_buf()));
    keeper.set_state(ResumeState {
      current: Some(local.clone()),
      queue: vec![local],
      ..state(&[], 0)
    });
    keeper.write().unwrap();
    assert!(load(&dir, "ytmusic").unwrap().missing);
  }

  #[test]
  fn the_saved_queue_is_bounded_around_the_current_track_and_tracks_are_slimmed() {
    let mut player = PlayerState::new(1);
    let ids: Vec<String> = (0..5000).map(|n| n.to_string()).collect();
    let mut list: Vec<Track> = ids.iter().map(|id| track(id)).collect();
    list[4000]
      .extra
      .insert("lyricsCache".into(), json!([{ "label": "x" }]));
    list[4000]
      .extra
      .insert("filePath".into(), json!("C:/a.mp3"));
    list[4000].added_at = Some(1);
    player.play_list(list[4000].clone(), list, 4000, "ytmusic");
    let saved = capture(&player);
    assert_eq!(saved.queue.len(), MAX_QUEUE);
    let index = saved.index.unwrap();
    assert_eq!(saved.queue[index].id.as_deref(), Some("4000"));
    assert_eq!(index, MAX_QUEUE / 4);
    let kept = &saved.queue[index];
    assert_eq!(kept.added_at, None);
    assert!(kept.extra.contains_key("filePath"));
    assert!(!kept.extra.contains_key("lyricsCache"));
    player.index = Some(4990);
    let saved = capture(&player);
    assert_eq!(saved.queue.last().unwrap().id.as_deref(), Some("4999"));
    assert_eq!(
      saved.queue[saved.index.unwrap()].id.as_deref(),
      Some("4990")
    );
    let bytes = serde_json::to_vec(&saved).unwrap().len();
    assert!(bytes < 300 * 1024, "{bytes}");
  }

  #[test]
  fn the_keeper_writes_nothing_without_a_change() {
    let dir = TempDir::new("resume-unchanged");
    let keeper = Keeper::new(Some(dir.to_path_buf()));
    keeper.write().unwrap();
    assert!(!dir.join(STATE_FILE).exists());
    keeper.set_state(state(&["a"], 0));
    keeper.set_position(ResumePosition::new(
      "ytmusic:a".into(),
      Duration::from_secs(5),
    ));
    keeper.write().unwrap();
    fs::remove_file(dir.join(STATE_FILE)).unwrap();
    fs::remove_file(dir.join(POSITION_FILE)).unwrap();
    keeper.write().unwrap();
    assert!(!dir.join(STATE_FILE).exists());
    assert!(!dir.join(POSITION_FILE).exists());
    keeper.note_position(Duration::from_secs(7));
    keeper.write().unwrap();
    assert!(!dir.join(STATE_FILE).exists());
    let written: ResumePosition =
      serde_json::from_slice(&fs::read(dir.join(POSITION_FILE)).unwrap()).unwrap();
    assert_eq!(written.position_ms, 7000);
  }

  #[test]
  fn the_restore_brings_back_queue_index_shuffle_scope_and_plays_at_the_position() {
    let mut app = app();
    app.restore_playback(
      restore(state(&["a", "b", "c"], 1), Duration::from_secs(73)),
      true,
    );
    assert_eq!(app.player.queue, tracks(&["a", "b", "c"]));
    assert_eq!(app.player.index, Some(1));
    assert!(app.player.shuffle);
    assert_eq!(app.player.scope.as_deref(), Some("pl:abc"));
    assert!(!app.player.loading);
    let effects = app.update(Message::Player(PlayerMessage::Resume));
    let (token, start, resolved) = resolve_of(&effects).expect("track resolution");
    assert_eq!(token, app.player.token);
    assert_eq!(start, Duration::from_secs(73));
    assert_eq!(resolved.id.as_deref(), Some("b"));
    assert!(app.player.loading);
    assert!(
      effects
        .iter()
        .any(|effect| matches!(effect, Effect::AudioMix(..)))
    );
    // The resolved stream loads at the position, playing.
    let effects = app.update(Message::Player(PlayerMessage::Resolved {
      token,
      start,
      crossfade: None,
      result: Ok(Source::File("b.mp3".into()).into()),
    }));
    assert!(matches!(
      effects.as_slice(),
      [Effect::AudioLoadSource(_, at, _)] if *at == Duration::from_secs(73)
    ));
    // A single restart.
    assert!(resolve_of(&app.update(Message::Player(PlayerMessage::Resume))).is_none());
  }

  #[test]
  fn the_restore_does_not_rewrite_the_state_it_just_read() {
    let mut app = app();
    app.restore_playback(restore(state(&["a", "b"], 0), Duration::ZERO), false);
    let effects = app.update(Message::Player(PlayerMessage::ToggleRepeat));
    assert_eq!(saves(&effects), (0, 0));
  }

  #[test]
  fn without_start_the_restored_track_waits() {
    let mut app = app();
    app.restore_playback(restore(state(&["a"], 0), Duration::from_secs(9)), false);
    let effects = app.update(Message::Player(PlayerMessage::Resume));
    assert!(resolve_of(&effects).is_none());
    assert!(!app.player.loading);
  }

  #[test]
  fn a_blocked_track_is_skipped_like_next() {
    let mut app = app();
    assert!(app.data.toggle_block_track(&track("b")));
    let mut saved = state(&["a", "b", "c"], 1);
    saved.shuffle = false;
    app.restore_playback(restore(saved, Duration::from_secs(50)), true);
    let effects = app.update(Message::Player(PlayerMessage::Resume));
    let (_, start, resolved) = resolve_of(&effects).unwrap();
    assert_eq!(resolved.id.as_deref(), Some("c"));
    assert_eq!(start, Duration::ZERO);
    assert_eq!(app.player.index, Some(2));
  }

  #[test]
  fn a_missing_local_file_moves_on_and_nothing_playable_plays_nothing() {
    let mut moved = app();
    let mut saved = state(&["a", "b"], 0);
    saved.shuffle = false;
    moved.restore_playback(
      Restore {
        state: saved,
        position: Duration::from_secs(5),
        missing: true,
      },
      true,
    );
    let (_, _, resolved) =
      resolve_of(&moved.update(Message::Player(PlayerMessage::Resume))).unwrap();
    assert_eq!(resolved.id.as_deref(), Some("b"));

    let mut alone = app();
    alone.restore_playback(
      Restore {
        state: state(&["a"], 0),
        position: Duration::ZERO,
        missing: true,
      },
      true,
    );
    let effects = alone.update(Message::Player(PlayerMessage::Resume));
    assert!(resolve_of(&effects).is_none());
    assert!(!alone.player.loading);
    assert!(!alone.playback.is_playing);
  }

  #[test]
  fn a_listen_counted_before_closing_is_not_counted_again_after_the_resume() {
    let mut app = app();
    app.restore_playback(restore(state(&["a"], 0), Duration::from_secs(50)), true);
    app.update(Message::Player(PlayerMessage::Resume));
    app.update(Message::Audio(AudioEvent::Loaded {
      duration: Some(Duration::from_secs(200)),
      sample_rate: 48_000,
    }));
    for second in 50..=120 {
      app.update(Message::Audio(AudioEvent::Position(Duration::from_secs(
        second,
      ))));
    }
    app.update(Message::Player(PlayerMessage::Next));
    assert!(app.stats.is_empty());
  }

  #[test]
  fn a_resumed_track_not_found_is_skipped_without_a_retry() {
    let mut app = app();
    app.restore_playback(
      restore(state(&["a", "b"], 0), Duration::from_secs(20)),
      true,
    );
    let effects = app.update(Message::Player(PlayerMessage::Resume));
    let (token, ..) = resolve_of(&effects).unwrap();
    let effects = app.update(Message::Player(PlayerMessage::Resolved {
      token,
      start: Duration::from_secs(20),
      crossfade: None,
      result: Err(crate::stream::ResolveError::NotFound),
    }));
    assert!(
      !effects
        .iter()
        .any(|effect| matches!(effect, Effect::ResumeRetry(..)))
    );
    let (_, start, _) = resolve_of(&effects).unwrap();
    assert_eq!(start, Duration::ZERO);
    assert_eq!(app.player.index, Some(1));
  }

  #[test]
  fn a_resumed_track_refused_by_youtube_is_not_retried_but_can_be_played() {
    let mut app = app();
    app.restore_playback(
      restore(state(&["a", "b"], 0), Duration::from_secs(20)),
      true,
    );
    let effects = app.update(Message::Player(PlayerMessage::Resume));
    let (token, ..) = resolve_of(&effects).unwrap();
    let effects = app.update(Message::Player(PlayerMessage::Resolved {
      token,
      start: Duration::from_secs(20),
      crossfade: None,
      result: Err(crate::stream::ResolveError::Refused),
    }));
    assert!(
      matches!(effects.as_slice(), [Effect::Toast(..)]),
      "{effects:?}"
    );
    assert!(app.resume.pending.is_none());
    assert_eq!(app.player.index, Some(0));
    let effects = app.update(Message::Player(PlayerMessage::TogglePlay));
    assert!(resolve_of(&effects).is_some(), "{effects:?}");
  }

  #[test]
  fn the_chosen_version_is_kept_for_the_next_launch() {
    let mut track = Track::default();
    track
      .extra
      .insert("chosenVideoId".to_string(), "ccccccccccc".into());
    assert_eq!(slim(&track).chosen_video(), Some("ccccccccccc"));
  }

  #[test]
  fn a_failed_resolution_is_retried_a_bounded_number_of_times_then_shown() {
    let mut app = app();
    app.restore_playback(restore(state(&["a"], 0), Duration::from_secs(20)), true);
    let effects = app.update(Message::Player(PlayerMessage::Resume));
    let (mut token, ..) = resolve_of(&effects).unwrap();
    for delay in RETRY_DELAYS {
      let effects = app.update(Message::Player(PlayerMessage::Resolved {
        token,
        start: Duration::from_secs(20),
        crossfade: None,
        result: Err("offline".into()),
      }));
      assert_eq!(effects, vec![Effect::ResumeRetry(token, delay)]);
      let effects = app.update(Message::Player(PlayerMessage::ResumeRetry(token)));
      let (next, start, _) = resolve_of(&effects).unwrap();
      assert!(next > token);
      assert_eq!(start, Duration::from_secs(20));
      token = next;
    }
    // The resume gave up: the ordinary retries of a failed resolution take over, then the toast.
    for _ in 0..2 {
      let effects = app.update(Message::Player(PlayerMessage::Resolved {
        token,
        start: Duration::from_secs(20),
        crossfade: None,
        result: Err("offline".into()),
      }));
      assert!(
        matches!(effects.as_slice(), [Effect::ResolveRetry { .. }]),
        "{effects:?}"
      );
      let effects = app.update(Message::Player(PlayerMessage::ResolveRetry {
        token,
        start: Duration::from_secs(20),
        crossfade: None,
      }));
      token = effects
        .iter()
        .find_map(|effect| match effect {
          Effect::ResolveTrack { token, .. } => Some(*token),
          _ => None,
        })
        .unwrap();
    }
    let effects = app.update(Message::Player(PlayerMessage::Resolved {
      token,
      start: Duration::from_secs(20),
      crossfade: None,
      result: Err("offline".into()),
    }));
    assert!(
      matches!(effects.as_slice(), [Effect::Toast(..)]),
      "{effects:?}"
    );
  }

  #[test]
  fn the_fallback_starts_like_the_window_and_the_window_then_starts_nothing_twice() {
    let mut app = app();
    app.settings.proxy_enabled = true;
    app.settings.proxy_active = Some("http://proxy.invalid:8080".to_string());
    app.ui.manage.storage.proxy_at_launch = app.settings.proxy_active.clone();
    app.settings.sound.output_device = Some("device".to_string());
    app.restore_playback(restore(state(&["a"], 0), Duration::from_secs(20)), true);
    let effects = app.update(Message::Player(PlayerMessage::Resume));
    let at = |wanted: fn(&Effect) -> bool| effects.iter().position(wanted);
    let proxy = at(|effect| {
      matches!(
        effect,
        Effect::CoreJson {
          path: "/api/proxy-check",
          ..
        }
      )
    });
    let device = at(|effect| matches!(effect, Effect::AudioDevice(_)));
    let resolve = at(|effect| matches!(effect, Effect::ResolveTrack { .. }));
    assert!(
      proxy.is_some() && device.is_some() && resolve.is_some(),
      "{effects:?}"
    );
    assert!(proxy < resolve && device < resolve);
    let opened = app.update(Message::WindowOpened {
      position: None,
      size: iced::Size::new(800.0, 600.0),
    });
    assert!(resolve_of(&opened).is_none());
    assert!(
      !opened
        .iter()
        .any(|effect| matches!(effect, Effect::AudioDevice(_)))
    );
    // And the other way round: the window first, the fallback then restarts nothing.
    let mut app = self::app();
    app.restore_playback(restore(state(&["a"], 0), Duration::from_secs(20)), true);
    let opened = app.update(Message::WindowOpened {
      position: None,
      size: iced::Size::new(800.0, 600.0),
    });
    assert!(resolve_of(&opened).is_some());
    let later = app.update(Message::Player(PlayerMessage::Resume));
    assert!(resolve_of(&later).is_none());
  }

  #[test]
  fn a_retry_only_resolves_again_and_keeps_the_track_loading() {
    let mut app = app();
    app.restore_playback(restore(state(&["a"], 0), Duration::from_secs(20)), true);
    let (token, ..) = resolve_of(&app.update(Message::Player(PlayerMessage::Resume))).unwrap();
    app.update(Message::Player(PlayerMessage::Resolved {
      token,
      start: Duration::from_secs(20),
      crossfade: None,
      result: Err("offline".into()),
    }));
    assert!(app.player.loading);
    let effects = app.update(Message::Player(PlayerMessage::ResumeRetry(token)));
    assert!(
      matches!(effects.as_slice(), [Effect::ResolveTrack { .. }]),
      "{effects:?}"
    );
    assert!(app.player.loading);
  }

  #[test]
  fn a_seek_while_playing_waits_for_the_next_interval_and_a_paused_seek_is_saved() {
    let mut app = playing(&["a", "b"], 0);
    assert_eq!(saves(&position(&mut app, 0)), (0, 1));
    for _ in 0..5 {
      let effects = app.update(Message::Player(PlayerMessage::SeekBy(5.0)));
      assert_eq!(saves(&effects), (0, 0));
    }
    app.update(Message::Player(PlayerMessage::TogglePlay));
    let effects = app.update(Message::Player(PlayerMessage::SeekBy(5.0)));
    assert_eq!(saves(&effects), (0, 1));
  }

  #[test]
  fn the_extra_keys_shown_in_the_queue_survive_slimming() {
    let mut full = track("a");
    for key in ["explicit_lyrics", "badges", "no", "durationMs"] {
      full.extra.insert(key.to_string(), json!(1));
    }
    full.extra.insert("heavy".to_string(), json!("x"));
    let slim = slim(&full);
    assert_eq!(slim.extra.len(), 4);
    assert!(!slim.extra.contains_key("heavy"));
  }
  #[test]
  fn another_track_cancels_a_pending_retry() {
    let mut app = app();
    app.data.favorites = tracks(&["x"]);
    app.restore_playback(restore(state(&["a"], 0), Duration::from_secs(20)), true);
    let (token, ..) = resolve_of(&app.update(Message::Player(PlayerMessage::Resume))).unwrap();
    app.update(Message::Player(PlayerMessage::Resolved {
      token,
      start: Duration::ZERO,
      crossfade: None,
      result: Err("offline".into()),
    }));
    app.player.play_single(track("x"), "ytmusic");
    app.start_current(None);
    assert!(resolve_of(&app.update(Message::Player(PlayerMessage::ResumeRetry(token)))).is_none());
  }

  #[test]
  fn track_changes_pause_and_seek_are_saved_and_positions_at_most_every_ten_seconds() {
    let mut app = playing(&["a", "b"], 0);
    // The queue was saved on track change; the position is saved on the track's first tick.
    assert_eq!(saves(&position(&mut app, 0)), (0, 1));
    assert_eq!(saves(&position(&mut app, 4)), (0, 0));
    assert_eq!(saves(&position(&mut app, 9)), (0, 0));
    assert_eq!(saves(&position(&mut app, 10)), (0, 1));
    assert_eq!(saves(&position(&mut app, 15)), (0, 0));
    let effects = app.update(Message::Player(PlayerMessage::TogglePlay));
    assert_eq!(saves(&effects), (0, 1));
    // When paused, nothing changes: nothing is written.
    assert_eq!(
      saves(&app.update(Message::Player(PlayerMessage::ToggleRepeat))),
      (0, 0)
    );
    let effects = app.update(Message::Player(PlayerMessage::SeekBy(5.0)));
    assert_eq!(saves(&effects), (0, 1));
    let effects = app.update(Message::Player(PlayerMessage::ToggleShuffle));
    assert_eq!(saves(&effects), (1, 0));
    let effects = app.update(Message::Player(PlayerMessage::Next));
    let (state_saves, _) = saves(&effects);
    assert_eq!(state_saves, 1);
    let Some(Effect::SaveResume(saved)) = effects
      .iter()
      .find(|effect| matches!(effect, Effect::SaveResume(_)))
    else {
      panic!()
    };
    assert!(saved.current.is_some());
  }

  #[test]
  fn a_queue_change_without_a_new_track_is_saved() {
    let mut app = playing(&["a", "b", "c"], 0);
    position(&mut app, 0);
    let effects = app.update(Message::Ui(crate::ui::UiMessage::ClearQueue));
    assert_eq!(saves(&effects).0, 1, "{effects:?}");
  }

  #[test]
  fn a_jam_queue_is_never_saved_and_the_personal_one_stays() {
    let mut app = playing(&["a", "b"], 0);
    position(&mut app, 0);
    app.jam = Some(Box::new(crate::jam::state::JamState::new(
      crate::jam::Role::Guest,
      "moi",
    )));
    app.player.queue = tracks(&["j1", "j2"]);
    app.player.play_external(track("j1"), Some(0));
    app.player.loading = false;
    assert_eq!(saves(&position(&mut app, 30)), (0, 0));
    assert!(!app.resume_live());
    assert_eq!(
      saves(&app.update(Message::Player(PlayerMessage::ToggleRepeat))),
      (0, 0)
    );
  }

  #[test]
  fn the_watch_is_light_for_engine_events() {
    let tick = Watch::of(&Message::Audio(AudioEvent::Position(Duration::ZERO)));
    assert!(tick.light && tick.tick);
    let ended = Watch::of(&Message::Audio(AudioEvent::Ended));
    assert!(ended.light && !ended.tick);
    let next = Watch::of(&Message::Player(PlayerMessage::Next));
    assert!(!next.light && !next.tick);
  }

  fn saved_then_restored(before: &App) -> App {
    let json = serde_json::to_vec(&capture(&before.player)).unwrap();
    let mut after = app();
    after.restore_playback(
      Restore {
        state: serde_json::from_slice(&json).unwrap(),
        position: Duration::ZERO,
        missing: false,
      },
      false,
    );
    after
  }

  #[test]
  fn what_each_place_was_asked_for_comes_back_after_a_restart() {
    let mut before = app();
    let list = tracks(&["a", "b", "c"]);
    before.player.play_list(list[0].clone(), list, 0, "ytmusic");
    before.player.radio = true;
    before.player.asked = Asked::picked(Origin::Chosen);
    before.player.radio_origin = Origin::Autoplay;
    before.player.append_page(tracks(&["d"]));
    let at = before.player.enqueue(tracks(&["q"]));
    before.player.pick_place(at);

    let mut after = saved_then_restored(&before);
    assert_eq!(after.player.asked, Asked::picked(Origin::Chosen));
    assert_eq!(after.player.radio_origin, Origin::Autoplay);
    after.player.play_at(at);
    assert_eq!(after.player.asked, Asked::picked(Origin::List));
    after.player.play_at(4);
    assert_eq!(after.player.asked, Asked::of(Origin::Autoplay));
  }

  #[test]
  fn a_state_file_from_before_the_origins_loses_nothing() {
    let old = json!({
      "version": 1,
      "queue": [{ "id": "a" }, { "id": "b" }],
      "index": 1,
      "current": { "id": "b" },
      "scope": "favorites",
    });
    let mut app = app();
    app.restore_playback(
      Restore {
        state: serde_json::from_value(old).unwrap(),
        position: Duration::ZERO,
        missing: false,
      },
      false,
    );
    assert_eq!(app.player.queue.len(), 2);
    assert_eq!(app.player.index, Some(1));
    assert_eq!(app.player.scope.as_deref(), Some("favorites"));
    assert_eq!(app.player.asked, Asked::default());
  }

  #[test]
  fn an_unknown_origin_or_a_wrong_count_costs_only_the_origins() {
    for bad in [json!([["later", false, 2]]), json!([["radio", false, 7]])] {
      let state = json!({
        "version": 1,
        "queue": [{ "id": "a" }, { "id": "b" }],
        "index": 0,
        "current": { "id": "a" },
        "asked": bad,
        "currentAsked": ["later", true],
        "radioOrigin": 5,
      });
      let mut app = app();
      app.restore_playback(
        Restore {
          state: serde_json::from_value(state).unwrap(),
          position: Duration::ZERO,
          missing: false,
        },
        false,
      );
      assert_eq!(app.player.queue.len(), 2, "{bad}");
      assert_eq!(app.player.asked, Asked::default(), "{bad}");
      app.player.play_at(1);
      assert_eq!(app.player.asked, Asked::default(), "{bad}");
    }
  }
}
