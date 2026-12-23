//! Playback queue and transport, no I/O (`playTrack`, `playNext`, `playPrev`, audio element events).

use crate::user_data::Track;
use std::collections::HashSet;
use std::time::Duration;

/// Threshold past which `previous` restarts the track (`playPrev`).
pub const PREVIOUS_RESTART_AFTER: Duration = Duration::from_secs(3);
const QUEUE_HISTORY_MAX: usize = 200;
const PLAY_HISTORY_MAX: usize = 100;
/// Preloads the next track and prepares autoplay, after this playback time.
const PREPARE_AFTER: Duration = Duration::from_secs(5);
const RADIO_REFILL_REMAINING: usize = 3;
pub(crate) const MAX_STREAM_RETRIES: u32 = 2;
/// Continuous playback after a retry that restores all the retries.
const RETRY_RESET_AFTER: Duration = Duration::from_secs(30);
const CUT_MIN_DURATION: f64 = 25.0;
const CUT_MARGIN: f64 = 12.0;
const CROSSFADE_MIN_DURATION: f64 = 20.0;

/// What `next` asks of the app.
#[derive(Debug, Clone, PartialEq)]
pub enum NextStep {
  /// Queue empty, or radio with no continuation for now.
  Nothing,
  Play(Box<Track>),
  /// End of radio: fill the queue, then call back [`PlayerState::advance`].
  RefillRadio,
  /// End of queue: search for tracks, then [`PlayerState::append_autoplay`] or [`PlayerState::advance`].
  Autoplay,
}

/// What `previous` asks of the app.
#[derive(Debug, Clone, PartialEq)]
pub enum PrevStep {
  Nothing,
  /// Restart the current track.
  Restart,
  Play(Box<Track>),
}

/// What the end of a track asks of the app.
#[derive(Debug, Clone, PartialEq)]
pub enum EndStep {
  /// Repeat: replay the track from the start.
  Restart,
  /// Stream cut before the end: resume at this position.
  Recover(Duration),
  /// Continue: the next track, via [`PlayerState::next`].
  Next,
}

/// Triggers carried by the playback position.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PositionTriggers {
  /// Start the crossfade to the next track, over this duration.
  pub crossfade: Option<u32>,
  /// Preload the next track's stream and prepare autoplay.
  pub prepare_next: bool,
}

/// Queue and transport state.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerState {
  pub queue: Vec<Track>,
  /// `queueIndex`: `None` if no queue track is playing.
  pub index: Option<usize>,
  pub queue_history: Vec<usize>,
  /// Places of the queue already heard in the current shuffle round. Session only.
  round: HashSet<usize>,
  pub play_history: Vec<Track>,
  pub current: Option<Track>,
  pub shuffle: bool,
  pub repeat: bool,
  /// `isRadioQueue`.
  pub radio: bool,
  /// `myWaveActive`.
  pub my_wave: bool,
  /// Track the radio started from; `None` with `radio`: the "For you" radio. Session only.
  pub radio_seed: Option<Track>,
  /// Token of the next page of the track radio. Session only.
  pub radio_continuation: Option<String>,
  /// Generation of the radio: a reply of an older one is dropped. Session only.
  pub radio_gen: u64,
  /// Scope (`favorites`, `pl:<id>`) of the list that produced the queue; `None`: other origin.
  pub scope: Option<String>,
  /// Crossfade duration in seconds, 0: disabled.
  pub crossfade: u32,
  /// The requested track has not started yet.
  pub loading: bool,
  /// The current load ends with a fade: the previous track is still playing.
  pub crossfade_pending: bool,
  /// Token of the last requested track: an older response is ignored.
  pub token: u64,
  /// Changes only when another track (or the same one again) starts, not when its stream is resolved again.
  pub track_gen: u64,
  pub stream_retries: u32,
  /// First position played after the last retry.
  retry_anchor: Option<Duration>,
  /// Failed resolutions of the current track since the last success.
  pub resolve_failures: u32,
  /// Tracks not found in a row, since the last one that played.
  pub not_found: u32,
  /// The current track never sounded: it does not join the play history.
  unplayable: bool,
  crossfade_triggered: bool,
  prepared: bool,
  rng: u64,
}

impl PlayerState {
  #[must_use]
  pub fn new(seed: u64) -> Self {
    Self {
      queue: Vec::new(),
      index: None,
      queue_history: Vec::new(),
      round: HashSet::new(),
      play_history: Vec::new(),
      current: None,
      shuffle: false,
      repeat: false,
      radio: false,
      my_wave: false,
      radio_seed: None,
      radio_continuation: None,
      radio_gen: 0,
      scope: None,
      crossfade: 0,
      loading: false,
      crossfade_pending: false,
      token: 0,
      track_gen: 0,
      stream_retries: 0,
      retry_anchor: None,
      resolve_failures: 0,
      not_found: 0,
      unplayable: false,
      crossfade_triggered: false,
      prepared: false,
      rng: seed | 1,
    }
  }

  /// xorshift generator: `update` stays pure and tests reproducible.
  fn random_below(&mut self, bound: usize) -> usize {
    self.rng ^= self.rng << 13;
    self.rng ^= self.rng >> 7;
    self.rng ^= self.rng << 17;
    (self.rng % bound.max(1) as u64) as usize
  }

  /// Fisher-Yates shuffle (the `Play` button of a playlist).
  pub fn shuffle_list<T>(&mut self, list: &mut [T]) {
    for index in (1..list.len()).rev() {
      let other = self.random_below(index + 1);
      list.swap(index, other);
    }
  }

  fn record_played(&mut self, index: usize) {
    self.round.insert(index);
    if self.queue_history.last() != Some(&index) {
      self.queue_history.push(index);
    }
    if self.queue_history.len() > QUEUE_HISTORY_MAX {
      self.queue_history.remove(0);
    }
  }

  /// The queue was replaced: `index` is all that was heard of it.
  pub fn reset_places(&mut self, index: Option<usize>) {
    self.index = index;
    self.queue_history = index.into_iter().collect();
    self.round = index.into_iter().collect();
  }

  /// `count` tracks were inserted at `at`.
  pub fn shift_places(&mut self, at: usize, count: usize) {
    let shift = |index: usize| if index >= at { index + count } else { index };
    self.index = self.index.map(shift);
    for index in &mut self.queue_history {
      *index = shift(*index);
    }
    self.round = self.round.iter().copied().map(shift).collect();
  }

  fn push_play_history(&mut self, track: Track) {
    if self
      .play_history
      .last()
      .is_some_and(|last| last.id == track.id)
    {
      return;
    }
    self.play_history.push(track);
    if self.play_history.len() > PLAY_HISTORY_MAX {
      self.play_history.remove(0);
    }
  }

  fn start(&mut self, track: Track, going_back: bool) {
    let unplayable = std::mem::take(&mut self.unplayable);
    if let Some(current) = self.current.take()
      && current.id != track.id
      && !going_back
      && !unplayable
    {
      self.push_play_history(current);
    }
    self.current = Some(track);
    self.loading = true;
    self.token += 1;
    self.track_gen += 1;
    self.stream_retries = 0;
    self.retry_anchor = None;
    self.resolve_failures = 0;
    self.crossfade_triggered = false;
    self.crossfade_pending = false;
    self.prepared = false;
  }

  /// `playTrack` with a list: the list becomes the queue.
  pub fn play_list(&mut self, track: Track, list: Vec<Track>, start: usize, platform: &str) {
    self.start(track.clone(), false);
    self.scope = None;
    self.queue = list;
    let index = if self
      .queue
      .get(start)
      .is_some_and(|at| at.is_same(&track, platform))
    {
      Some(start)
    } else {
      self
        .queue
        .iter()
        .position(|at| at.is_same(&track, platform))
    };
    let index = index.unwrap_or_else(|| {
      self.queue.insert(0, track);
      0
    });
    self.reset_places(Some(index));
  }

  /// `playTrack` without a list: the track joins the queue if it is not there.
  pub fn play_single(&mut self, track: Track, platform: &str) {
    self.start(track.clone(), false);
    let index = self
      .queue
      .iter()
      .position(|at| at.is_same(&track, platform))
      .unwrap_or_else(|| {
        self.queue.push(track);
        self.queue.len() - 1
      });
    self.index = Some(index);
    self.record_played(index);
  }

  /// Track `index` of the queue, chosen by the user or by `next`.
  fn play_index(&mut self, index: usize) -> Option<Track> {
    let track = self.queue.get(index)?.clone();
    self.start(track.clone(), false);
    self.index = Some(index);
    self.record_played(index);
    Some(track)
  }

  /// "Previous" must not come back to the current track.
  pub fn forget_current(&mut self) {
    self.unplayable = true;
    if self.index.is_some() && self.queue_history.last() == self.index.as_ref() {
      self.queue_history.pop();
    }
  }

  /// Ends the radio, whatever its kind.
  pub fn stop_radio(&mut self) {
    self.radio = false;
    self.radio_seed = None;
    self.radio_continuation = None;
    self.radio_gen = self.radio_gen.wrapping_add(1);
  }

  /// Should the radio be filled after a track starts?
  #[must_use]
  pub fn radio_needs_refill(&self) -> bool {
    self.radio && self.remaining() <= RADIO_REFILL_REMAINING
  }

  fn remaining(&self) -> usize {
    self.index.map_or(self.queue.len(), |index| {
      self.queue.len().saturating_sub(index + 1)
    })
  }

  fn at_end(&self) -> bool {
    self.remaining() == 0
  }

  /// `playNext`. `blocked` says whether a track is blocked.
  pub fn next(&mut self, blocked: &dyn Fn(&Track) -> bool, autoplay: bool) -> NextStep {
    if self.queue.is_empty() {
      return NextStep::Nothing;
    }
    if self.radio && self.at_end() {
      return NextStep::RefillRadio;
    }
    if !self.radio && !self.shuffle && self.at_end() && autoplay {
      return NextStep::Autoplay;
    }
    self.advance(blocked)
  }

  /// Continuation of `playNext` without filling the queue: shuffle (every track once per round), else the next track, else back to the start.
  pub fn advance(&mut self, blocked: &dyn Fn(&Track) -> bool) -> NextStep {
    if self.queue.is_empty() {
      return NextStep::Nothing;
    }
    if self.shuffle {
      let eligible: Vec<usize> = (0..self.queue.len())
        .filter(|&index| !blocked(&self.queue[index]))
        .collect();
      if eligible.is_empty() {
        return NextStep::Nothing;
      }
      let keep = (eligible.len() / 2).max(1);
      let mut left = eligible.clone();
      left.retain(|index| !self.round.contains(index));
      if left.is_empty() {
        self.round.clear();
        left = eligible;
      }
      // Over two rounds, the end of the first does not come back at the start of the second.
      let recent = &self.queue_history[self.queue_history.len().saturating_sub(keep)..];
      let pool: Vec<usize> = left
        .iter()
        .copied()
        .filter(|index| !recent.contains(index))
        .collect();
      let candidates = if pool.is_empty() { &left } else { &pool };
      let pick = candidates[self.random_below(candidates.len())];
      return self
        .play_index(pick)
        .map_or(NextStep::Nothing, |track| NextStep::Play(Box::new(track)));
    }
    let len = self.queue.len();
    let mut next = self.index.map_or(0, |index| index + 1);
    let mut attempts = 0;
    while attempts < len {
      if next >= len {
        if self.my_wave {
          return NextStep::Nothing;
        }
        next = 0;
      }
      if !blocked(&self.queue[next]) {
        break;
      }
      next += 1;
      attempts += 1;
    }
    // Everything is blocked: a blocked track is not restarted.
    if len > 0 && attempts >= len {
      return NextStep::Nothing;
    }
    let next = if next >= len { 0 } else { next };
    self
      .play_index(next)
      .map_or(NextStep::Nothing, |track| NextStep::Play(Box::new(track)))
  }

  /// The next `next` will be a shuffle draw (not a radio top-up).
  #[must_use]
  pub fn shuffle_applies(&self) -> bool {
    self.shuffle && !self.queue.is_empty() && !(self.radio && self.at_end())
  }

  /// Plays track `index` of the queue, chosen by a shuffle plugin.
  pub fn play_at(&mut self, index: usize) -> NextStep {
    self
      .play_index(index)
      .map_or(NextStep::Nothing, |track| NextStep::Play(Box::new(track)))
  }

  /// Track imposed by the jam host: the queue does not change, `index` is its place in the queue.
  pub fn play_external(&mut self, track: Track, index: Option<usize>) {
    self.start(track, false);
    self.reset_places(index);
  }

  /// Queue restored at launch: the track waits, without loading, for the resume to restart it.
  pub fn restore(&mut self, queue: Vec<Track>, index: Option<usize>, current: Option<Track>) {
    self.reset_places(index.filter(|&index| index < queue.len()));
    self.queue = queue;
    self.play_history.clear();
    self.current = current;
    self.loading = false;
    self.token += 1;
    self.track_gen += 1;
  }

  /// Restarts the current track under a new token. `false` without a track.
  pub fn restart_current(&mut self) -> bool {
    let Some(track) = self.current.clone() else {
      return false;
    };
    let track_gen = self.track_gen;
    self.start(track, true);
    self.track_gen = track_gen;
    true
  }

  /// The radio received tracks: plays the first one not blocked, starting from the next.
  pub fn play_after_refill(&mut self, blocked: &dyn Fn(&Track) -> bool) -> NextStep {
    let start = self.index.map_or(0, |index| index + 1);
    let found = (start..self.queue.len()).find(|&index| !blocked(&self.queue[index]));
    match found {
      Some(index) => self
        .play_index(index)
        .map_or(NextStep::Nothing, |track| NextStep::Play(Box::new(track))),
      None => self.advance(blocked),
    }
  }

  /// `startAutoplay`: the tracks found join the queue, which becomes a radio.
  pub fn append_autoplay(&mut self, found: Vec<Track>) -> NextStep {
    if found.is_empty() {
      return NextStep::Nothing;
    }
    let start = self.queue.len();
    self.queue.extend(found);
    self.radio = true;
    self.radio_gen = self.radio_gen.wrapping_add(1);
    self
      .play_index(start)
      .map_or(NextStep::Nothing, |track| NextStep::Play(Box::new(track)))
  }

  /// `playPrev`.
  pub fn prev(
    &mut self,
    position: Duration,
    platform: &str,
    blocked: &dyn Fn(&Track) -> bool,
  ) -> PrevStep {
    if position > PREVIOUS_RESTART_AFTER {
      return PrevStep::Restart;
    }
    while let Some(previous) = self.play_history.pop() {
      if blocked(&previous) {
        continue;
      }
      self.start(previous.clone(), true);
      if let Some(index) = self
        .queue
        .iter()
        .position(|at| at.id == previous.id || at.is_same(&previous, platform))
      {
        self.index = Some(index);
      }
      return PrevStep::Play(Box::new(previous));
    }
    if self.queue.is_empty() {
      return PrevStep::Nothing;
    }
    while self.queue_history.len() > 1 {
      self.queue_history.pop();
      let Some(&index) = self.queue_history.last() else {
        break;
      };
      if index >= self.queue.len() {
        break;
      }
      if blocked(&self.queue[index]) {
        continue;
      }
      let track = self.queue[index].clone();
      self.start(track.clone(), false);
      self.index = Some(index);
      return PrevStep::Play(Box::new(track));
    }
    let len = self.queue.len();
    let first = self
      .index
      .filter(|&index| index > 0)
      .map_or(len - 1, |index| index - 1);
    // Cyclic backward step, skipping blocked tracks and, unless the queue holds a single track, the current track.
    let Some(previous) = (0..len)
      .map(|step| (first + len - step) % len)
      .find(|&at| !blocked(&self.queue[at]) && (len == 1 || self.index != Some(at)))
    else {
      return PrevStep::Nothing;
    };
    let track = self.queue[previous].clone();
    self.start(track.clone(), false);
    self.index = Some(previous);
    self.queue_history = vec![previous];
    self.round.insert(previous);
    PrevStep::Play(Box::new(track))
  }

  /// End of the track, `ended` event.
  pub fn ended(&mut self, position: Duration, duration: f64) -> EndStep {
    if self.repeat {
      return EndStep::Restart;
    }
    let local = self.current.as_ref().is_none_or(Track::is_local);
    let pos = position.as_secs_f64();
    if !local
      && duration > CUT_MIN_DURATION
      && pos < duration - CUT_MARGIN
      && self.stream_retries < MAX_STREAM_RETRIES
    {
      self.stream_retries += 1;
      self.retry_anchor = None;
      return EndStep::Recover(position);
    }
    EndStep::Next
  }

  /// `true` if the stream can resume after an error (`recoverCurrentStream`).
  pub fn retry_stream(&mut self) -> bool {
    if self.current.as_ref().is_none_or(Track::is_local)
      || self.stream_retries >= MAX_STREAM_RETRIES
    {
      return false;
    }
    self.stream_retries += 1;
    self.retry_anchor = None;
    self.token += 1;
    self.loading = true;
    true
  }

  /// The crossfade has not happened: it can still trigger.
  pub fn cancel_crossfade_trigger(&mut self) {
    self.crossfade_triggered = false;
  }

  /// Events carried by the position (`timeupdate`). `live`: live stream.
  pub fn position_changed(
    &mut self,
    position: Duration,
    duration: f64,
    live: bool,
  ) -> PositionTriggers {
    let mut triggers = PositionTriggers::default();
    if self.stream_retries > 0 {
      let anchor = *self.retry_anchor.get_or_insert(position);
      if position.saturating_sub(anchor) >= RETRY_RESET_AFTER {
        self.stream_retries = 0;
        self.retry_anchor = None;
      }
    }
    let pos = position.as_secs_f64();
    let fade = f64::from(self.crossfade);
    if self.crossfade > 0
      && !self.crossfade_triggered
      && !self.repeat
      && duration > (fade * 2.0).max(CROSSFADE_MIN_DURATION)
      && pos >= duration - fade
      && !live
    {
      self.crossfade_triggered = true;
      triggers.crossfade = Some(self.crossfade);
    }
    if !self.prepared && position > PREPARE_AFTER {
      self.prepared = true;
      triggers.prepare_next = true;
    }
    triggers
  }

  /// The track that follows, for preloading. `None` in shuffle: the draw is not done yet.
  #[must_use]
  pub fn upcoming(&self) -> Option<&Track> {
    if self.shuffle {
      return None;
    }
    self.queue.get(self.index? + 1)
  }

  /// Should autoplay be prepared (`maybePrepareAutoplay`)?
  #[must_use]
  pub fn should_prepare_autoplay(&self, autoplay: bool) -> bool {
    autoplay
      && !self.radio
      && !self.shuffle
      && !self.repeat
      && self.current.is_some()
      && !self.queue.is_empty()
      && self.at_end()
  }

  /// `removeQueueTracks`.
  pub fn remove_from_queue(&mut self, indices: &[usize]) {
    let mut removed: Vec<usize> = indices
      .iter()
      .copied()
      .filter(|&index| index < self.queue.len())
      .collect();
    removed.sort_unstable();
    removed.dedup();
    if removed.is_empty() {
      return;
    }
    let before = |index: usize| removed.partition_point(|&at| at < index);
    let remap = |index: usize| (!removed.contains(&index)).then(|| index - before(index));
    self.index = self.index.and_then(|index| {
      if removed.contains(&index) {
        (index - before(index)).checked_sub(1)
      } else {
        Some(index - before(index))
      }
    });
    self.queue_history = self
      .queue_history
      .iter()
      .filter_map(|&index| remap(index))
      .collect();
    self.round = self
      .round
      .iter()
      .filter_map(|&index| remap(index))
      .collect();
    let mut position = 0;
    self.queue.retain(|_| {
      let keep = !removed.contains(&position);
      position += 1;
      keep
    });
  }

  /// Drag and drop in the queue (`renderQueueView`).
  pub fn move_in_queue(&mut self, from: usize, to: usize) {
    if crate::track_sort::move_item(&mut self.queue, from, to) {
      let remap = |index: usize| crate::track_sort::remap_after_move(index, from, to);
      self.index = self.index.map(remap);
      for index in &mut self.queue_history {
        *index = remap(*index);
      }
      self.round = self.round.iter().copied().map(remap).collect();
    }
  }

  /// `Clear queue`.
  pub fn clear_queue(&mut self) {
    self.stop_radio();
    self.queue.clear();
    self.reset_places(None);
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const P: &str = "ytmusic";

  fn track(id: &str) -> Track {
    Track {
      id: Some(id.to_string()),
      title: Some(id.to_uppercase()),
      ..Track::default()
    }
  }

  fn tracks(ids: &[&str]) -> Vec<Track> {
    ids.iter().map(|id| track(id)).collect()
  }

  fn none(_: &Track) -> bool {
    false
  }

  fn playing(ids: &[&str], at: usize) -> PlayerState {
    let mut player = PlayerState::new(42);
    let list = tracks(ids);
    player.play_list(list[at].clone(), list, at, P);
    player
  }

  fn played(step: &NextStep) -> &str {
    let NextStep::Play(track) = step else {
      panic!("{step:?}")
    };
    track.id.as_deref().unwrap()
  }

  #[test]
  fn next_plays_the_following_track() {
    let mut player = playing(&["a", "b", "c"], 0);
    assert_eq!(played(&player.next(&none, true)), "b");
    assert_eq!(player.index, Some(1));
    assert_eq!(player.current.as_ref().unwrap().id.as_deref(), Some("b"));
  }

  #[test]
  fn next_at_the_end_asks_for_autoplay_when_it_is_on() {
    let mut player = playing(&["a", "b"], 1);
    assert_eq!(player.next(&none, true), NextStep::Autoplay);
  }

  #[test]
  fn next_at_the_end_wraps_around_without_autoplay() {
    let mut player = playing(&["a", "b"], 1);
    assert_eq!(played(&player.next(&none, false)), "a");
  }

  #[test]
  fn next_at_the_end_with_repeat_on_still_wraps_only_the_natural_end_restarts() {
    let mut player = playing(&["a", "b"], 1);
    player.repeat = true;
    assert_eq!(played(&player.next(&none, false)), "a");
    assert_eq!(
      player.ended(Duration::from_secs(10), 10.0),
      EndStep::Restart
    );
  }

  #[test]
  fn the_end_of_a_radio_asks_for_more_tracks() {
    let mut player = playing(&["a", "b"], 1);
    player.radio = true;
    assert_eq!(player.next(&none, true), NextStep::RefillRadio);
    player.queue.extend(tracks(&["c"]));
    assert_eq!(played(&player.play_after_refill(&none)), "c");
  }

  #[test]
  fn a_my_wave_without_more_tracks_stops_instead_of_looping() {
    let mut player = playing(&["a"], 0);
    player.radio = true;
    player.my_wave = true;
    assert_eq!(player.advance(&none), NextStep::Nothing);
  }

  #[test]
  fn the_radio_is_refilled_with_three_tracks_left() {
    let mut player = playing(&["a", "b", "c", "d", "e"], 0);
    player.radio = true;
    assert!(!player.radio_needs_refill());
    player.next(&none, true);
    assert!(player.radio_needs_refill());
  }

  #[test]
  fn autoplay_appends_its_tracks_and_becomes_a_radio() {
    let mut player = playing(&["a"], 0);
    assert_eq!(player.next(&none, true), NextStep::Autoplay);
    assert_eq!(played(&player.append_autoplay(tracks(&["x", "y"]))), "x");
    assert!(player.radio);
    assert_eq!(player.queue.len(), 3);
    assert_eq!(player.index, Some(1));
  }

  #[test]
  fn autoplay_without_a_result_falls_back_to_the_loop() {
    let mut player = playing(&["a", "b"], 1);
    assert_eq!(player.append_autoplay(Vec::new()), NextStep::Nothing);
    assert!(!player.radio);
    assert_eq!(played(&player.advance(&none)), "a");
  }

  #[test]
  fn blocked_tracks_are_skipped() {
    let mut player = playing(&["a", "b", "c"], 0);
    let blocked = |t: &Track| t.id.as_deref() == Some("b");
    assert_eq!(played(&player.next(&blocked, false)), "c");
  }

  #[test]
  fn shuffle_never_repeats_immediately() {
    let mut player = playing(&["a", "b", "c", "d", "e", "f"], 0);
    player.shuffle = true;
    let mut last = 0;
    for _ in 0..500 {
      player.next(&none, true);
      let index = player.index.unwrap();
      assert_ne!(index, last);
      last = index;
    }
  }

  #[test]
  fn shuffle_avoids_the_recent_half_of_the_queue() {
    let mut player = playing(&["a", "b", "c", "d"], 0);
    player.shuffle = true;
    for _ in 0..200 {
      let recent: Vec<usize> = player.queue_history.iter().rev().take(2).copied().collect();
      player.next(&none, true);
      assert!(
        !recent.contains(&player.index.unwrap()),
        "{recent:?} {:?}",
        player.index
      );
    }
  }

  /// Places played by `count` calls to `next`.
  fn drawn(player: &mut PlayerState, count: usize) -> Vec<usize> {
    (0..count)
      .map(|_| {
        player.next(&none, true);
        player.index.unwrap()
      })
      .collect()
  }

  #[test]
  fn shuffle_plays_every_track_once_before_any_again() {
    let ids: Vec<String> = (0..30).map(|n| n.to_string()).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut player = playing(&ids, 7);
    player.shuffle = true;
    let mut round = drawn(&mut player, 29);
    round.push(7);
    round.sort_unstable();
    assert_eq!(round, (0..30).collect::<Vec<_>>());
    for _ in 0..5 {
      let mut round = drawn(&mut player, 30);
      round.sort_unstable();
      assert_eq!(round, (0..30).collect::<Vec<_>>());
    }
  }

  #[test]
  fn a_shuffle_round_follows_the_changes_of_the_queue() {
    let mut player = playing(&["a", "b", "c", "d", "e", "f"], 0);
    player.shuffle = true;
    let mut heard = vec!["a".to_string()];
    for _ in 0..2 {
      heard.push(played(&player.next(&none, true)).to_string());
    }
    player.move_in_queue(0, 5);
    let gone = player
      .queue
      .iter()
      .position(|t| t.id.as_deref() == Some("a"));
    player.remove_from_queue(&[gone.unwrap()]);
    player.queue.push(track("g"));
    for _ in 0..4 {
      heard.push(played(&player.next(&none, true)).to_string());
    }
    heard.sort();
    assert_eq!(heard, ["a", "b", "c", "d", "e", "f", "g"]);
  }

  #[test]
  fn a_new_list_starts_a_new_shuffle_round() {
    let mut player = playing(&["a", "b", "c"], 0);
    player.shuffle = true;
    drawn(&mut player, 2);
    player.play_list(track("d"), tracks(&["d", "e", "f"]), 0, "youtube");
    let mut round = drawn(&mut player, 2);
    round.sort_unstable();
    assert_eq!(round, [1, 2]);
  }

  #[test]
  fn shuffle_does_not_ask_for_autoplay_and_skips_blocked_tracks() {
    let mut player = playing(&["a", "b", "c"], 2);
    player.shuffle = true;
    let blocked = |t: &Track| t.id.as_deref() == Some("a");
    assert_eq!(played(&player.next(&blocked, true)), "b");
  }

  #[test]
  fn shuffle_with_only_blocked_tracks_does_nothing() {
    let mut player = playing(&["a"], 0);
    player.shuffle = true;
    assert_eq!(player.next(&|_| true, true), NextStep::Nothing);
  }

  #[test]
  fn shuffle_with_a_single_track_plays_it_again() {
    let mut player = playing(&["a"], 0);
    player.shuffle = true;
    assert_eq!(played(&player.next(&none, true)), "a");
  }

  #[test]
  fn shuffling_a_list_keeps_every_element_and_changes_the_order() {
    let mut player = PlayerState::new(42);
    let mut list: Vec<u32> = (0..50).collect();
    player.shuffle_list(&mut list);
    assert_ne!(list, (0..50).collect::<Vec<u32>>());
    list.sort_unstable();
    assert_eq!(list, (0..50).collect::<Vec<u32>>());
  }

  #[test]
  fn previous_after_three_seconds_restarts_the_track() {
    let mut player = playing(&["a", "b"], 1);
    assert_eq!(
      player.prev(Duration::from_millis(3001), P, &none),
      PrevStep::Restart
    );
    assert_eq!(player.index, Some(1));
  }

  #[test]
  fn previous_at_three_seconds_exactly_goes_back() {
    let mut player = playing(&["a", "b"], 0);
    player.next(&none, false);
    let PrevStep::Play(track) = player.prev(PREVIOUS_RESTART_AFTER, P, &none) else {
      panic!()
    };
    assert_eq!(track.id.as_deref(), Some("a"));
    assert_eq!(player.index, Some(0));
  }

  #[test]
  fn previous_walks_back_through_what_was_played() {
    let mut player = playing(&["a", "b", "c"], 0);
    player.next(&none, false);
    player.next(&none, false);
    let back = |player: &mut PlayerState| {
      let PrevStep::Play(track) = player.prev(Duration::ZERO, P, &none) else {
        panic!()
      };
      track.id.unwrap()
    };
    assert_eq!(back(&mut player), "b");
    assert_eq!(back(&mut player), "a");
  }

  #[test]
  fn previous_skips_the_blocked_tracks_of_the_queue_history() {
    let mut player = playing(&["a", "b", "c"], 0);
    player.next(&none, false);
    player.next(&none, false);
    player.play_history.clear();
    assert_eq!(player.queue_history, [0, 1, 2]);
    let blocked = |t: &Track| t.id.as_deref() == Some("b");
    let PrevStep::Play(track) = player.prev(Duration::ZERO, P, &blocked) else {
      panic!()
    };
    assert_eq!(track.id.as_deref(), Some("a"));
    assert_eq!(player.index, Some(0));
    assert_eq!(player.queue_history, [0]);
  }

  #[test]
  fn previous_does_not_add_to_the_play_history() {
    let mut player = playing(&["a", "b"], 0);
    player.next(&none, false);
    player.prev(Duration::ZERO, P, &none);
    assert!(player.play_history.is_empty());
  }

  #[test]
  fn previous_at_the_start_wraps_to_the_last_track() {
    let mut player = playing(&["a", "b", "c"], 0);
    let PrevStep::Play(track) = player.prev(Duration::ZERO, P, &none) else {
      panic!()
    };
    assert_eq!(track.id.as_deref(), Some("c"));
    assert_eq!(player.queue_history, [2]);
  }

  #[test]
  fn previous_without_a_queue_does_nothing() {
    assert_eq!(
      PlayerState::new(1).prev(Duration::ZERO, P, &none),
      PrevStep::Nothing
    );
  }

  #[test]
  fn a_list_becomes_the_queue_and_a_missing_track_goes_first() {
    let mut player = PlayerState::new(1);
    player.play_list(track("z"), tracks(&["a", "b"]), 0, P);
    assert_eq!(player.queue[0].id.as_deref(), Some("z"));
    assert_eq!(player.index, Some(0));
    player.play_list(track("b"), tracks(&["a", "b"]), 0, P);
    assert_eq!(player.index, Some(1));
    assert_eq!(player.queue_history, [1]);
  }

  #[test]
  fn a_single_track_joins_the_queue_once() {
    let mut player = playing(&["a"], 0);
    player.play_single(track("b"), P);
    assert_eq!(player.queue.len(), 2);
    assert_eq!(player.index, Some(1));
    player.play_single(track("a"), P);
    assert_eq!(player.queue.len(), 2);
    assert_eq!(player.index, Some(0));
  }

  #[test]
  fn each_start_gets_a_new_token_so_late_answers_are_ignored() {
    let mut player = playing(&["a", "b"], 0);
    let first = player.token;
    player.next(&none, false);
    assert!(player.token > first);
    assert!(player.loading);
  }

  #[test]
  fn a_stream_cut_before_the_end_is_recovered_twice_then_moves_on() {
    let mut player = playing(&["a"], 0);
    let cut = Duration::from_secs(60);
    assert_eq!(player.ended(cut, 200.0), EndStep::Recover(cut));
    assert_eq!(player.ended(cut, 200.0), EndStep::Recover(cut));
    assert_eq!(player.ended(cut, 200.0), EndStep::Next);
  }

  #[test]
  fn a_real_end_moves_on() {
    let mut player = playing(&["a"], 0);
    assert_eq!(player.ended(Duration::from_secs(195), 200.0), EndStep::Next);
    assert_eq!(player.ended(Duration::from_secs(3), 20.0), EndStep::Next);
  }

  #[test]
  fn a_local_file_is_never_recovered() {
    let mut player = PlayerState::new(1);
    let local = Track {
      platform: Some("local".into()),
      ..track("l")
    };
    player.play_list(local.clone(), vec![local], 0, P);
    assert_eq!(player.ended(Duration::from_secs(60), 200.0), EndStep::Next);
    assert!(!player.retry_stream());
  }

  #[test]
  fn a_stream_error_is_retried_twice() {
    let mut player = playing(&["a"], 0);
    let token = player.token;
    assert!(player.retry_stream());
    assert!(player.token > token);
    assert!(player.retry_stream());
    assert!(!player.retry_stream());
  }

  fn crossfade_at(
    player: &mut PlayerState,
    position: f64,
    duration: f64,
    live: bool,
  ) -> Option<u32> {
    player
      .position_changed(Duration::from_secs_f64(position), duration, live)
      .crossfade
  }

  #[test]
  fn the_crossfade_starts_x_seconds_before_the_end_and_once() {
    let mut player = playing(&["a", "b"], 0);
    player.crossfade = 6;
    assert_eq!(crossfade_at(&mut player, 193.9, 200.0, false), None);
    assert_eq!(crossfade_at(&mut player, 194.0, 200.0, false), Some(6));
    assert_eq!(crossfade_at(&mut player, 195.0, 200.0, false), None);
  }

  #[test]
  fn the_crossfade_rule_matches_riff() {
    let mut off = playing(&["a"], 0);
    assert_eq!(crossfade_at(&mut off, 199.0, 200.0, false), None);
    let mut repeat = playing(&["a"], 0);
    repeat.crossfade = 6;
    repeat.repeat = true;
    assert_eq!(crossfade_at(&mut repeat, 199.0, 200.0, false), None);
    let mut short = playing(&["a"], 0);
    short.crossfade = 6;
    assert_eq!(crossfade_at(&mut short, 19.0, 20.0, false), None);
    let mut long_fade = playing(&["a"], 0);
    long_fade.crossfade = 12;
    assert_eq!(crossfade_at(&mut long_fade, 23.0, 24.0, false), None);
    assert_eq!(crossfade_at(&mut long_fade, 24.0, 24.1, false), Some(12));
    let mut live = playing(&["a"], 0);
    live.crossfade = 6;
    assert_eq!(crossfade_at(&mut live, 199.0, 200.0, true), None);
  }

  #[test]
  fn a_new_track_rearms_the_crossfade() {
    let mut player = playing(&["a", "b"], 0);
    player.crossfade = 6;
    assert_eq!(crossfade_at(&mut player, 199.0, 200.0, false), Some(6));
    player.next(&none, false);
    assert_eq!(crossfade_at(&mut player, 199.0, 200.0, false), Some(6));
  }

  #[test]
  fn the_next_track_is_prepared_once_after_five_seconds() {
    let mut player = playing(&["a", "b"], 0);
    let at = |player: &mut PlayerState, secs: u64| {
      player
        .position_changed(Duration::from_secs(secs), 200.0, false)
        .prepare_next
    };
    assert!(!at(&mut player, 5));
    assert!(at(&mut player, 6));
    assert!(!at(&mut player, 7));
    assert_eq!(player.upcoming().unwrap().id.as_deref(), Some("b"));
  }

  #[test]
  fn autoplay_is_prepared_only_on_the_last_track_of_a_plain_queue() {
    let last = playing(&["a"], 0);
    assert!(last.should_prepare_autoplay(true));
    assert!(!last.should_prepare_autoplay(false));
    assert!(!playing(&["a", "b"], 0).should_prepare_autoplay(true));
    let mut radio = playing(&["a"], 0);
    radio.radio = true;
    assert!(!radio.should_prepare_autoplay(true));
  }

  #[test]
  fn removing_from_the_queue_keeps_the_current_track() {
    let mut player = playing(&["a", "b", "c", "d"], 2);
    player.queue_history = vec![0, 2];
    player.remove_from_queue(&[0, 3, 99]);
    assert_eq!(player.queue, tracks(&["b", "c"]));
    assert_eq!(player.index, Some(1));
    assert_eq!(player.queue_history, [1]);
  }

  #[test]
  fn removing_the_current_track_keeps_the_next_one_next() {
    let mut player = playing(&["a", "b", "c"], 1);
    player.remove_from_queue(&[1]);
    assert_eq!(player.index, Some(0));
    assert_eq!(played(&player.next(&none, false)), "c");
  }

  #[test]
  fn removing_the_first_current_track_restarts_from_the_top() {
    let mut player = playing(&["a", "b"], 0);
    player.remove_from_queue(&[0]);
    assert_eq!(player.index, None);
    assert_eq!(played(&player.next(&none, false)), "b");
  }

  #[test]
  fn moving_in_the_queue_follows_the_current_track() {
    let mut player = playing(&["a", "b", "c"], 0);
    player.move_in_queue(0, 2);
    assert_eq!(player.index, Some(2));
    assert_eq!(player.queue_history, [2]);
    assert_eq!(player.queue[2].id.as_deref(), Some("a"));
  }

  #[test]
  fn a_restored_queue_waits_without_loading_and_drops_an_out_of_range_index() {
    let mut player = PlayerState::new(1);
    let token = player.token;
    player.restore(tracks(&["a", "b"]), Some(1), Some(track("b")));
    assert_eq!(player.index, Some(1));
    assert_eq!(player.queue_history, [1]);
    assert!(!player.loading);
    assert!(player.token > token);
    assert_eq!(played(&player.next(&none, false)), "a");
    player.restore(tracks(&["a"]), Some(5), None);
    assert_eq!(player.index, None);
    assert!(player.queue_history.is_empty());
    assert!(!player.restart_current());
  }

  #[test]
  fn restarting_the_current_track_takes_a_new_token_and_loads() {
    let mut player = playing(&["a", "b"], 1);
    player.loading = false;
    let token = player.token;
    assert!(player.restart_current());
    assert!(player.loading);
    assert!(player.token > token);
    assert!(player.play_history.is_empty());
    assert_eq!(player.index, Some(1));
  }

  #[test]
  fn clearing_the_queue_keeps_the_current_track_playing() {
    let mut player = playing(&["a", "b"], 0);
    player.radio = true;
    player.clear_queue();
    assert!(player.queue.is_empty());
    assert_eq!(player.index, None);
    assert!(!player.radio);
    assert!(player.current.is_some());
  }
}
