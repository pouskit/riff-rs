//! Gapless: the following track is resolved before the end of the current one and handed to the engine, which
//! takes it at the last sample.

use riff_taste::End;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::app::{App, Effect, SourceEffect};
use crate::loudness;
use crate::player::{EndStep, NextStep};
use crate::stream::{self, Playable, Prepared, ResolveError, ResolveOptions};
use crate::user_data::Track;

/// Time left on the current track from which the following one is asked for.
const PREPARE_WITHIN: Duration = Duration::from_secs(20);
/// Time left above which nothing stays prepared.
const KEEP_WITHIN: f64 = 40.0;

/// Longest a prepared stream is kept.
const READY_FOR: Duration = Duration::from_secs(3600);
/// Life its address must have left, in seconds, to be served.
const EXPIRY_MARGIN: u64 = 600;

/// What "Next", or the next extract of a blind test, would ask for: resolved and opened before it is asked.
#[derive(Clone)]
pub(crate) struct Ready {
  id: u64,
  track: Track,
  start: Duration,
  options: ResolveOptions,
  /// Playback it was asked behind: one that failed or was used is asked again behind another only.
  behind: u64,
  pending: bool,
  /// `None` while pending, once used, or after a failure.
  playable: Option<Playable>,
  expires: Option<u64>,
  pub(crate) at: Instant,
}

// A blind test prepares its next extract: nothing of it may reach a log.
impl std::fmt::Debug for Ready {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Ready")
  }
}

impl Ready {
  /// Same entry, version, cut, quality and network.
  fn is_for(&self, track: &Track, start: Duration, options: &ResolveOptions) -> bool {
    track.id == self.track.id
      && track.url == self.track.url
      && track.path == self.track.path
      && track.platform == self.track.platform
      && track.chosen_video() == self.track.chosen_video()
      && start == self.start
      && ResolveOptions {
        short: false,
        ..options.clone()
      } == self.options
  }

  fn is_fresh(&self) -> bool {
    let now = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .map_or(0, |since| since.as_secs());
    self.at.elapsed() < READY_FOR
      && self
        .expires
        .is_none_or(|expires| now.saturating_add(EXPIRY_MARGIN) < expires)
  }
}

/// A start asked for, until its first sound.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FirstSound {
  token: u64,
  at: Instant,
  ready: bool,
  kept: usize,
}

/// The track prepared behind the current one.
#[derive(Clone, Debug)]
pub(crate) struct Ahead {
  /// Told back by the engine when it takes over.
  pub(crate) id: u64,
  /// Playback it was prepared behind.
  track_gen: u64,
  pub(crate) track: Track,
  start: Duration,
  /// Gain given to the engine, once resolved.
  gain_db: f32,
  loudness: Option<f64>,
  state: State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
  Resolving,
  Queued,
  /// Not asked again: the real attempt comes at the end of the current track.
  Failed,
}

impl App {
  /// The track that must follow the current one without a gap, if its end can be foreseen.
  pub(crate) fn follower(&self) -> Option<&Track> {
    let current = self.player.current.as_ref()?;
    if self.player.loading
      || self.blind_active()
      || self.player.repeat
      || self.player.crossfade > 0
      || self.sleep_at_end()
      || self.jam_is_guest()
      || (self.plugins.picks && self.player.shuffle)
      || self.ui.download.preview_end.is_some()
      || self.next_track_changes_sound()
    {
      return None;
    }
    // A live stream has no end.
    let duration = self.playback.duration?.as_secs_f64();
    if duration - self.playback.position.as_secs_f64() > KEEP_WITHIN {
      return None;
    }
    // A cut that ends first moves to the next track by itself.
    if self
      .saved_trim(current)
      .is_some_and(|(_, end)| end < duration)
    {
      return None;
    }
    let in_jam = self.jam.is_some();
    self
      .player
      .upcoming(&|track| !in_jam && self.data.is_blocked(track))
  }

  fn start_of(&self, track: &Track) -> Duration {
    self
      .saved_trim(track)
      .map_or(Duration::ZERO, |(start, _)| Duration::from_secs_f64(start))
  }

  /// Same entry, same version, same cut.
  fn is_prepared(&self, track: &Track, ahead: &Ahead) -> bool {
    let mut chosen = track.clone();
    self.adopt_chosen_video(&mut chosen);
    chosen.id == ahead.track.id
      && chosen.url == ahead.track.url
      && chosen.path == ahead.track.path
      && chosen.platform == ahead.track.platform
      && chosen.chosen_video() == ahead.track.chosen_video()
      && self.start_of(track) == ahead.start
  }

  /// At each position: asks for the following track once the end is near.
  pub(crate) fn prepare_ahead(&mut self) -> Option<Effect> {
    let left = self
      .playback
      .duration?
      .saturating_sub(self.playback.position);
    if self.ahead.is_some() || left > PREPARE_WITHIN {
      return None;
    }
    let next = self.follower()?;
    let start = self.start_of(next);
    // The same request as for a track about to play.
    let Effect::ResolveTrack { track, options, .. } = self.resolve_effect(next, start, None, false)
    else {
      return None;
    };
    let id = self.next_unique();
    self.ahead = Some(Ahead {
      id,
      track_gen: self.player.track_gen,
      track: (*track).clone(),
      start,
      gain_db: 0.0,
      loudness: None,
      state: State::Resolving,
    });
    Some(Effect::ResolveNext { id, track, options })
  }

  /// After a message that may move the queue: drops what no longer follows.
  pub(crate) fn check_ahead(&mut self) -> Option<Effect> {
    let ahead = self.ahead.as_ref()?;
    let stale = ahead.track_gen != self.player.track_gen
      || self
        .follower()
        .is_none_or(|next| !self.is_prepared(next, ahead))
      || (ahead.state == State::Queued && ahead.gain_db != self.gain_for(ahead.loudness));
    if stale { self.drop_ahead() } else { None }
  }

  pub(crate) fn drop_ahead(&mut self) -> Option<Effect> {
    self.ahead.take().map(|_| Effect::AudioDropNext)
  }

  pub(crate) fn next_resolved(
    &mut self,
    id: u64,
    result: Result<Playable, ResolveError>,
  ) -> Vec<Effect> {
    let Some(mut ahead) = self.ahead.take_if(|ahead| ahead.id == id) else {
      return Vec::new();
    };
    let mut effects = Vec::new();
    match result {
      Ok(Playable {
        source,
        loudness: announced,
      }) => {
        let key = loudness::key_of(&ahead.track, &self.data.platform);
        let (known, level, write) = self.level_for(Some(key), announced);
        ahead.loudness = known;
        ahead.gain_db = level.gain_db;
        ahead.state = State::Queued;
        effects.extend(write);
        effects.push(Effect::AudioPrepareNext(
          id,
          SourceEffect(source),
          ahead.start,
          level,
        ));
      }
      // Nothing to show: the track gets its real attempt when the current one ends.
      Err(error) => {
        tracing::warn!(
          reason = %riff_core::logging::redact_urls(&error.to_string()),
          "next track not prepared"
        );
        ahead.state = State::Failed;
      }
    }
    self.ahead = Some(ahead);
    effects
  }

  /// What "Next", or the next extract, would ask for, when preparing it helps.
  pub(crate) fn wanted(&self) -> Option<(Track, Duration, ResolveOptions)> {
    // Offline, nothing to open. A guest plays what its host says.
    if self.ui.home.offline || self.jam_is_guest() {
      return None;
    }
    let (next, start) = if self.blind_active() {
      self.blind_upcoming()?
    } else {
      if self.player.current.is_none()
        || self.player.repeat
        || (self.plugins.picks && self.player.shuffle)
      {
        return None;
      }
      let in_jam = self.jam.is_some();
      let next = self
        .player
        .upcoming(&|track| !in_jam && self.data.is_blocked(track))?;
      (next.clone(), self.start_of(next))
    };
    if next.is_local() || next.is_cached || self.offline_has(&next) {
      return None;
    }
    let Effect::ResolveTrack { track, options, .. } =
      self.resolve_effect(&next, start, None, false)
    else {
      return None;
    };
    let options = ResolveOptions {
      short: false,
      ..options
    };
    Some((*track, start, options))
  }

  /// Asks for what is wanted, unless it is there or on its way. One preparation at a time.
  pub(crate) fn prepare_ready(&mut self) -> Option<Effect> {
    // The engine holds the next track already, or the current one has not been heard long enough. A blind test
    // prepares as soon as its extract is heard.
    if self.ahead.is_some()
      || self.player.loading
      || !(self.blind_active() || self.player.prepare_due())
    {
      return None;
    }
    // What is there was compared with what follows after each message that may change it ([`App::check_ready`]).
    let blind = self.blind_active();
    if self
      .ready
      .as_ref()
      .is_some_and(|ready| ready.pending || !blind && ready.playable.is_some() && ready.is_fresh())
    {
      return None;
    }
    let (track, start, options) = self.wanted()?;
    let behind = self.player.track_gen;
    if self.ready.as_ref().is_some_and(|ready| {
      ready.is_for(&track, start, &options)
        && (ready.behind == behind || (ready.playable.is_some() && ready.is_fresh()))
    }) {
      return None;
    }
    let id = self.next_unique();
    self.ready = Some(Ready {
      id,
      track: track.clone(),
      start,
      options: options.clone(),
      behind,
      pending: true,
      playable: None,
      expires: None,
      at: Instant::now(),
    });
    Some(Effect::Prepare {
      id,
      track: Box::new(track),
      options,
      start,
    })
  }

  pub(crate) fn ready_resolved(
    &mut self,
    id: u64,
    result: Result<Prepared, ResolveError>,
  ) -> Vec<Effect> {
    if !self
      .ready
      .as_ref()
      .is_some_and(|ready| ready.pending && ready.id == id)
    {
      return Vec::new();
    }
    let wanted = self.wanted();
    let Some(ready) = &mut self.ready else {
      return Vec::new();
    };
    ready.pending = false;
    if !wanted.is_some_and(|(track, start, options)| ready.is_for(&track, start, &options)) {
      self.ready = None;
      return self.prepare_ready().into_iter().collect();
    }
    match result {
      Ok(Prepared { playable, expires }) => {
        ready.playable = Some(playable);
        ready.expires = expires;
        ready.at = Instant::now();
      }
      // The reason may name the track: the real attempt reports its own.
      Err(_) => tracing::warn!("track not prepared"),
    }
    Vec::new()
  }

  /// Drops the bytes of what would no longer be asked for.
  pub(crate) fn check_ready(&mut self) {
    // Between two extracts, the next one is what was prepared: nothing to compare with.
    if self.blind_active()
      || !self
        .ready
        .as_ref()
        .is_some_and(|ready| ready.playable.is_some())
    {
      return;
    }
    let wanted = self.wanted();
    if let Some(ready) = &self.ready
      && !wanted.is_some_and(|(track, start, options)| ready.is_for(&track, start, &options))
    {
      self.ready = None;
    }
  }

  /// The prepared stream for this request, a single time.
  fn take_ready(
    &mut self,
    track: &Track,
    start: Duration,
    options: &ResolveOptions,
  ) -> Option<Playable> {
    let ready = self.ready.as_mut()?;
    if !ready.is_for(track, start, options) || !ready.is_fresh() {
      return None;
    }
    ready.playable.take()
  }

  /// Answers at once the requests for a stream that was prepared.
  pub(crate) fn serve_ready(&mut self, effects: &mut [Effect]) {
    for effect in effects {
      let served = match effect {
        Effect::ResolveTrack {
          token,
          track,
          options,
          start,
          crossfade,
        } => self
          .take_ready(track, *start, options)
          .map(|playable| Effect::ServeTrack {
            token: *token,
            start: *start,
            crossfade: *crossfade,
            source: SourceEffect(playable.source),
            loudness: playable.loudness,
          }),
        Effect::ResolveNext { id, track, options } => self
          .ahead
          .as_ref()
          .filter(|ahead| ahead.id == *id)
          .map(|ahead| ahead.start)
          .and_then(|start| self.take_ready(track, start, options))
          .map(|playable| Effect::ServeNext {
            id: *id,
            source: SourceEffect(playable.source),
            loudness: playable.loudness,
          }),
        _ => None,
      };
      if let Some(served) = served {
        *effect = served;
      }
    }
  }

  /// A start without a fade: its first sound is timed.
  pub(crate) fn await_first_sound(&mut self, effects: &[Effect]) {
    let at = Instant::now();
    let found = effects.iter().find_map(|effect| match effect {
      Effect::ResolveTrack {
        token,
        crossfade: None,
        ..
      } => Some(FirstSound {
        token: *token,
        at,
        ready: false,
        kept: 0,
      }),
      Effect::ServeTrack {
        token,
        crossfade: None,
        source,
        ..
      } => Some(FirstSound {
        token: *token,
        at,
        ready: true,
        kept: stream::kept_len(&source.0),
      }),
      _ => None,
    });
    if found.is_some() {
      self.first_sound = found;
    }
  }

  pub(crate) fn log_first_sound(&mut self) {
    if let Some(first) = self.first_sound.take()
      && first.token == self.player.token
    {
      tracing::info!(
        ms = u64::try_from(first.at.elapsed().as_millis()).unwrap_or(u64::MAX),
        ready = first.ready,
        kept = first.kept,
        "first sound"
      );
    }
  }

  /// The engine has moved to the prepared track by itself: the app follows, or takes it back.
  pub(crate) fn advanced(&mut self, id: u64) -> Vec<Effect> {
    let follows = self.ahead.as_ref().is_some_and(|ahead| {
      ahead.id == id
        && self
          .follower()
          .is_some_and(|next| self.is_prepared(next, ahead))
    });
    let ahead = self.ahead.take();
    let Some(track) = self.player.current.clone() else {
      self.playback.is_playing = false;
      self.playback.duration = None;
      return vec![Effect::AudioPause];
    };
    // Asked once: it counts the resumes.
    let step = self
      .player
      .ended(self.playback.position, self.duration_secs());
    let playing = self.playback.is_playing;
    let mut effects = vec![Effect::AudioPause];
    if let Some(ahead) = ahead.filter(|_| follows && step == EndStep::Next) {
      let closed = self.close_listen(End::Ended);
      let data = &self.data;
      let in_jam = self.jam.is_some();
      let next = self.player.next(
        &|track| !in_jam && data.is_blocked(track),
        data.autoplay && !in_jam,
      );
      if matches!(next, NextStep::Play(_)) {
        tracing::info!("track ended: next, without a gap");
        self.jam_follow_queue();
        self.track_loudness = ahead.loudness;
        let mut effects = closed;
        effects.extend(self.begin_current(None, true));
        self.advanced_paused = !playing;
        return effects;
      }
      effects.extend(closed);
      effects.extend(self.apply_next(next, None));
    } else {
      effects.extend(self.end_step(&track, step));
    }
    // The engine holds a track the app does not show: without a load on its way, the next play reloads.
    if !self.player.loading {
      self.playback.duration = None;
    }
    effects
  }
}

#[cfg(test)]
#[path = "ready_tests.rs"]
mod tests;
