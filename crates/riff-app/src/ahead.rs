//! Gapless: the following track is resolved before the end of the current one and handed to the engine, which
//! takes it at the last sample.

use riff_taste::End;
use std::time::Duration;

use crate::app::{App, Effect, SourceEffect};
use crate::loudness;
use crate::player::{EndStep, NextStep};
use crate::stream::{Playable, ResolveError};
use crate::user_data::Track;

/// Time left on the current track from which the following one is asked for.
const PREPARE_WITHIN: Duration = Duration::from_secs(20);
/// Time left above which nothing stays prepared.
const KEEP_WITHIN: f64 = 40.0;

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
