//! Playback queue and transport, no I/O (`playTrack`, `playNext`, `playPrev`, audio element events).

use crate::taste::song_id;
use crate::track_sort;
use crate::user_data::Track;
use riff_taste::{Origin, SongId};
use std::collections::{HashMap, HashSet};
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

/// Why a song plays: where its place of the queue came from, and whether this very song was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Asked {
  pub origin: Origin,
  pub picked: bool,
}

impl Asked {
  /// Came from `origin`, without anyone asking for this song.
  #[must_use]
  pub const fn of(origin: Origin) -> Self {
    Self {
      origin,
      picked: false,
    }
  }

  #[must_use]
  pub const fn picked(origin: Origin) -> Self {
    Self {
      origin,
      picked: true,
    }
  }
}

impl Default for Asked {
  fn default() -> Self {
    Self::of(Origin::List)
  }
}

/// What goes with each place of the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place {
  /// Place in the order before the shuffle; only meaningful in shuffle.
  rank: u32,
  /// Added by hand.
  manual: bool,
  asked: Asked,
}

/// What the recommendations last said of the songs, for the shuffle.
#[derive(Debug, Clone, Default, PartialEq)]
struct Notes {
  of: HashMap<SongId, f64>,
  /// The default platform of the ids.
  platform: String,
}

/// A draw without replacement in proportion to `e^(note / 2)` (`note / 2` plus a Gumbel noise, the best first), as
/// places in `notes`. No note: the median one. `-inf`: after all the others. `uniform` gives numbers of `(0, 1)`.
fn weighted_order(notes: &[Option<f64>], uniform: &mut dyn FnMut() -> f64) -> Vec<usize> {
  let mut known: Vec<f64> = notes.iter().flatten().copied().collect();
  known.retain(|note| note.is_finite());
  known.sort_unstable_by(f64::total_cmp);
  let middle = [known.len().saturating_sub(1) / 2, known.len() / 2].map(|at| known.get(at));
  let median = match middle {
    [Some(&low), Some(&high)] => f64::midpoint(low, high),
    _ => 0.0,
  };
  let mut keys: Vec<(bool, f64, usize)> = notes
    .iter()
    .enumerate()
    .map(|(at, &note)| {
      let gumbel = -(-uniform().ln()).ln();
      match note {
        Some(f64::NEG_INFINITY) => (false, gumbel, at),
        _ => {
          let note = note.filter(|note| note.is_finite()).unwrap_or(median);
          (true, note / 2.0 + gumbel, at)
        }
      }
    })
    .collect();
  keys.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)));
  keys.into_iter().map(|(_, _, at)| at).collect()
}

/// Chosen by Riff, and not by a list the listener made or opened.
const fn chosen_by_riff(origin: Origin) -> bool {
  matches!(
    origin,
    Origin::Now | Origin::ForYou | Origin::Mix | Origin::Radio | Origin::Autoplay
  )
}

/// What "Refresh" changes of what waits in the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renewal {
  /// The songs Riff chose make way for others.
  Songs,
  /// The rest of a shuffled list is drawn again.
  Draw,
}

/// The queue before [`PlayerState::renew`] or [`PlayerState::draw_again`], for [`PlayerState::restore_queue`].
#[derive(Debug, Clone)]
pub struct SavedQueue {
  queue: Vec<Track>,
  places: Vec<Place>,
  /// First place that is neither heard, nor playing, nor added by hand.
  rest: usize,
  index: Option<usize>,
  shuffle: bool,
  queue_gen: u64,
}

/// Queue and transport state.
/// What a blind test takes over from the player, given back at its end.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
  current: Option<Track>,
  index: Option<usize>,
  queue_history: Vec<usize>,
  pub play_history: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerState {
  /// Always in the order it plays.
  pub queue: Vec<Track>,
  /// `queueIndex`: `None` if no queue track is playing.
  pub index: Option<usize>,
  pub queue_history: Vec<usize>,
  /// Parallel to `queue`.
  places: Vec<Place>,
  /// Changes when another list becomes the queue, not when this one grows or moves on.
  pub queue_gen: u64,
  /// Reorder of the queue not yet taken by [`PlayerState::take_reorder`]: `reordered[new] = old`.
  reordered: Option<Vec<usize>>,
  pub play_history: Vec<Track>,
  pub current: Option<Track>,
  /// What `current` was asked for.
  pub asked: Asked,
  /// What the next pages of the radio are.
  pub radio_origin: Origin,
  /// Read only outside this type: see [`PlayerState::set_shuffle`].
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
  /// Track preloaded for the current one.
  preloaded: Option<Track>,
  notes: Notes,
  /// The shuffle has just mixed what follows: see [`PlayerState::take_fresh_mix`].
  fresh_mix: bool,
  rng: u64,
}

impl PlayerState {
  #[must_use]
  pub fn new(seed: u64) -> Self {
    Self {
      queue: Vec::new(),
      index: None,
      queue_history: Vec::new(),
      places: Vec::new(),
      queue_gen: 0,
      reordered: None,
      play_history: Vec::new(),
      current: None,
      asked: Asked::default(),
      radio_origin: Origin::Radio,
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
      preloaded: None,
      notes: Notes::default(),
      fresh_mix: false,
      rng: seed | 1,
    }
  }

  /// xorshift generator: `update` stays pure and tests reproducible.
  pub(crate) fn random_below(&mut self, bound: usize) -> usize {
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

  /// The notes the next draws go by; one that says nothing (NaN, `+inf`) is left out.
  pub fn set_notes(&mut self, mut notes: HashMap<SongId, f64>, platform: &str) {
    notes.retain(|_, note| note.is_finite() || *note == f64::NEG_INFINITY);
    self.notes = Notes {
      of: notes,
      platform: platform.to_string(),
    };
  }

  /// The recommendations are off: the draws are plain chance again.
  pub(crate) fn forget_notes(&mut self) {
    if !self.notes.of.is_empty() {
      self.notes = Notes::default();
    }
  }

  fn note_of(&self, index: usize) -> Option<f64> {
    if self.notes.of.is_empty() {
      return None;
    }
    let id = song_id(self.queue.get(index)?, &self.notes.platform);
    self.notes.of.get(&id).copied()
  }

  /// Shuffles these places of the queue, by the notes when some of them have one.
  fn draw(&mut self, places: &mut [usize]) {
    let notes: Vec<Option<f64>> = places.iter().map(|&at| self.note_of(at)).collect();
    if notes.iter().all(Option::is_none) {
      self.shuffle_list(places);
      return;
    }
    let steps = 1 << 30;
    let order = weighted_order(&notes, &mut || {
      (self.random_below(steps) as f64 + 0.5) / steps as f64
    });
    let drawn: Vec<usize> = order
      .iter()
      .filter_map(|&at| places.get(at).copied())
      .collect();
    places.copy_from_slice(&drawn);
  }

  /// Draws again what follows the current track and the tracks added by hand.
  pub(crate) fn redraw(&mut self) {
    self.repair();
    let start = self.after_current() + self.pending_manual();
    let mut order: Vec<usize> = (0..self.queue.len()).collect();
    if let Some(rest) = order.get_mut(start..) {
      self.draw(rest);
    }
    self.reorder(order);
  }

  /// `true` once after the shuffle was turned on or a list started in shuffle, with something left to draw.
  pub(crate) const fn take_fresh_mix(&mut self) -> bool {
    std::mem::replace(&mut self.fresh_mix, false)
  }

  fn record_played(&mut self, index: usize) {
    if self.queue_history.last() != Some(&index) {
      self.queue_history.push(index);
    }
    if self.queue_history.len() > QUEUE_HISTORY_MAX {
      self.queue_history.remove(0);
    }
  }

  /// `index` is all that was heard of the queue.
  fn reset_places(&mut self, index: Option<usize>) {
    self.index = index;
    self.queue_history = index.into_iter().collect();
  }

  /// A queue whose length was changed without these methods gets its missing places back.
  fn repair(&mut self) {
    let len = self.queue.len();
    if self.places.len() == len {
      return;
    }
    self.places.truncate(len);
    let mut rank = self.rank_after_all();
    self.places.resize_with(len, || {
      let place = Place {
        rank,
        manual: false,
        asked: Asked::default(),
      };
      rank = rank.saturating_add(1);
      place
    });
  }

  fn rank_after_all(&self) -> u32 {
    self
      .places
      .iter()
      .map(|place| place.rank)
      .max()
      .map_or(0, |max| max.saturating_add(1))
  }

  /// A new queue: its order is the original one, nothing in it was added by hand.
  fn reset_order(&mut self) {
    self.queue_gen = self.queue_gen.wrapping_add(1);
    self.places.clear();
    self.reordered = None;
    self.fresh_mix = false;
    self.repair();
  }

  /// First place after the current track.
  fn after_current(&self) -> usize {
    self
      .index
      .map_or(0, |index| index.saturating_add(1))
      .min(self.queue.len())
  }

  /// The rest of the queue: what follows the current track.
  #[must_use]
  pub fn up_next(&self) -> &[Track] {
    &self.queue[self.after_current()..]
  }

  /// Tracks added by hand still waiting: the run that follows the current track.
  #[must_use]
  pub fn pending_manual(&self) -> usize {
    self
      .places
      .iter()
      .skip(self.after_current())
      .take_while(|place| place.manual)
      .count()
  }

  /// Rearranges the queue: `order[new] = old`, a permutation. Index and history follow.
  fn reorder(&mut self, order: Vec<usize>) {
    if order.iter().copied().eq(0..self.queue.len()) {
      return;
    }
    let mut new_of = vec![0; self.queue.len()];
    for (new, &old) in order.iter().enumerate() {
      if let Some(slot) = new_of.get_mut(old) {
        *slot = new;
      }
    }
    let mut tracks: Vec<Option<Track>> = std::mem::take(&mut self.queue)
      .into_iter()
      .map(Some)
      .collect();
    self.queue = order
      .iter()
      .filter_map(|&old| tracks.get_mut(old)?.take())
      .collect();
    self.places = order
      .iter()
      .filter_map(|&old| self.places.get(old).copied())
      .collect();
    self.index = self.index.and_then(|old| new_of.get(old).copied());
    self.queue_history = self
      .queue_history
      .iter()
      .filter_map(|&old| new_of.get(old).copied())
      .collect();
    self.reordered = Some(match self.reordered.take() {
      Some(before) if before.len() == order.len() => order
        .iter()
        .filter_map(|&old| before.get(old).copied())
        .collect(),
      _ => order,
    });
  }

  /// The reorder of the queue since the last call, for what runs parallel to it: `order[new] = old`.
  pub fn take_reorder(&mut self) -> Option<Vec<usize>> {
    self.reordered.take()
  }

  #[must_use]
  pub const fn has_reorder(&self) -> bool {
    self.reordered.is_some()
  }

  /// On: what was heard stays in front, then the current track, the tracks added by hand, and the rest
  /// mixed. Off: back to the original order.
  pub fn set_shuffle(&mut self, on: bool) {
    if self.shuffle == on {
      return;
    }
    self.shuffle = on;
    self.repair();
    let len = self.queue.len();
    if !on {
      self.fresh_mix = false;
      let mut order: Vec<usize> = (0..len).collect();
      order.sort_by_key(|&at| self.places.get(at).map(|place| place.rank));
      self.reorder(order);
      return;
    }
    for (rank, place) in (0..).zip(&mut self.places) {
      place.rank = rank;
    }
    let current = self.index.filter(|&index| index < len);
    let heard: HashSet<usize> = self.queue_history.iter().copied().collect();
    let start = self.after_current();
    let waiting = start..start + self.pending_manual();
    let mut order: Vec<usize> = (0..len)
      .filter(|at| heard.contains(at) && current != Some(*at))
      .collect();
    order.extend(current);
    order.extend(waiting.clone().filter(|at| !heard.contains(at)));
    let mut rest: Vec<usize> = (0..len)
      .filter(|at| !heard.contains(at) && current != Some(*at) && !waiting.contains(at))
      .collect();
    self.fresh_mix = rest.len() > 1;
    self.shuffle_list(&mut rest);
    order.extend(rest);
    self.reorder(order);
  }

  /// Jam guest: shows the host's shuffle, the order comes with the host's queue.
  pub fn mirror_shuffle(&mut self, on: bool) {
    self.shuffle = on;
  }

  /// Jam guest: the host's queue replaces this one.
  pub fn mirror_queue(&mut self, queue: Vec<Track>, index: Option<usize>) {
    self.queue = queue;
    self.reset_order();
    self.reset_places(index);
  }

  fn insert(&mut self, at: usize, tracks: Vec<Track>, manual: bool) -> usize {
    self.repair();
    let len = self.queue.len();
    let at = at.min(len);
    let count = tracks.len();
    // At the end, a track of the list is also last in the original order; an insertion, or an addition by
    // hand, follows the track before it, so that it stays there when the shuffle is turned off.
    let first = if at == len && !manual {
      self.rank_after_all()
    } else {
      at.checked_sub(1)
        .and_then(|before| self.places.get(before))
        .map_or(0, |place| place.rank.saturating_add(1))
    };
    let added = u32::try_from(count).unwrap_or(u32::MAX);
    for place in &mut self.places {
      if place.rank >= first {
        place.rank = place.rank.saturating_add(added);
      }
    }
    self.places.splice(
      at..at,
      (0..added).map(|offset| Place {
        rank: first.saturating_add(offset),
        manual,
        asked: Asked::default(),
      }),
    );
    self.queue.splice(at..at, tracks);
    let shift = |index: usize| if index >= at { index + count } else { index };
    self.index = self.index.map(shift);
    for index in &mut self.queue_history {
      *index = shift(*index);
    }
    at
  }

  /// Tracks inserted at `at`. Returns where they went.
  pub fn insert_at(&mut self, at: usize, tracks: Vec<Track>) -> usize {
    self.insert(at, tracks, false)
  }

  /// `Play next`: right after the current track.
  pub fn insert_next(&mut self, tracks: Vec<Track>) -> usize {
    self.insert(self.after_current(), tracks, true)
  }

  /// `Add to queue`: after the tracks already added by hand and still waiting.
  pub fn enqueue(&mut self, tracks: Vec<Track>) -> usize {
    self.repair();
    self.insert(self.after_current() + self.pending_manual(), tracks, true)
  }

  /// Tracks added at the end, as they are.
  pub fn append(&mut self, tracks: Vec<Track>) {
    self.insert(self.queue.len(), tracks, false);
  }

  /// [`PlayerState::append`] of tracks that come from `origin`.
  pub fn append_from(&mut self, tracks: Vec<Track>, origin: Origin) {
    let start = self.queue.len();
    self.append(tracks);
    for place in self.places.iter_mut().skip(start) {
      place.asked = Asked::of(origin);
    }
  }

  /// The whole queue and the current track come from `origin`: said right after the queue is replaced.
  pub fn came_from(&mut self, origin: Origin) {
    self.repair();
    self.asked = Asked::of(origin);
    for place in &mut self.places {
      place.asked = self.asked;
    }
  }

  /// The current track was asked for this way, and so was its place.
  pub fn start_asked(&mut self, asked: Asked) {
    self.repair();
    self.asked = asked;
    if let Some(place) = self.index.and_then(|index| self.places.get_mut(index)) {
      place.asked = Asked::of(asked.origin);
    }
  }

  /// The song at place `at` was asked for: it is picked when it plays.
  pub fn pick_place(&mut self, at: usize) {
    self.repair();
    if let Some(place) = self.places.get_mut(at) {
      place.asked.picked = true;
    }
  }

  /// What each of the places `start..end` was asked for.
  pub fn asked_places(&self, start: usize, end: usize) -> impl Iterator<Item = Asked> {
    self
      .places
      .iter()
      .take(end)
      .skip(start)
      .map(|place| place.asked)
  }

  /// What was saved of the places of the restored queue.
  pub fn restore_asked(&mut self, asked: impl IntoIterator<Item = Asked>) {
    self.repair();
    for (place, asked) in self.places.iter_mut().zip(asked) {
      place.asked = asked;
    }
  }

  /// A page of radio or autoplay, added at the end: in shuffle, mixed within itself.
  pub fn append_page(&mut self, tracks: Vec<Track>) {
    let start = self.queue.len();
    self.append_from(tracks, self.radio_origin);
    if self.shuffle {
      self.mix_from(start);
    }
  }

  /// Mixes the places from `start` on, which neither the index nor the history point to.
  fn mix_from(&mut self, start: usize) {
    self.repair();
    for index in (start.saturating_add(1)..self.queue.len()).rev() {
      let other = start + self.random_below(index - start + 1);
      self.queue.swap(index, other);
      self.places.swap(index, other);
    }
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
    self.asked = Asked::default();
    self.loading = true;
    self.token += 1;
    self.track_gen += 1;
    self.stream_retries = 0;
    self.retry_anchor = None;
    self.resolve_failures = 0;
    self.crossfade_triggered = false;
    self.crossfade_pending = false;
    self.prepared = false;
    self.preloaded = None;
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
    self.reset_order();
    self.reset_places(Some(index));
    if self.shuffle {
      let mut order: Vec<usize> = (0..self.queue.len()).filter(|&at| at != index).collect();
      self.shuffle_list(&mut order);
      order.insert(0, index);
      self.fresh_mix = order.len() > 2;
      self.reorder(order);
      self.reordered = None;
    }
  }

  /// `playTrack` without a list: the track joins the queue if it is not there.
  pub fn play_single(&mut self, track: Track, platform: &str) {
    self.start(track.clone(), false);
    let index = self
      .queue
      .iter()
      .position(|at| at.is_same(&track, platform))
      .unwrap_or_else(|| {
        // In shuffle, right after the current track: what is left to hear stays ahead.
        let at = if self.shuffle {
          self.after_current()
        } else {
          self.queue.len()
        };
        self.insert_at(at, vec![track])
      });
    self.index = Some(index);
    self.record_played(index);
    self.asked = Asked::picked(Origin::List);
  }

  /// Track `index` of the queue, chosen by the user or by `next`.
  fn play_index(&mut self, index: usize) -> Option<Track> {
    let track = self.queue.get(index)?.clone();
    self.start(track.clone(), false);
    self.index = Some(index);
    self.record_played(index);
    self.repair();
    if let Some(place) = self.places.get(index) {
      self.asked = place.asked;
    }
    Some(track)
  }

  /// "Previous" plays a place again: nobody asks for that song.
  fn asked_back(&mut self, index: usize) {
    self.repair();
    self.asked = self
      .places
      .get(index)
      .map_or_else(Asked::default, |place| Asked::of(place.asked.origin));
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

  /// Continuation of `playNext` without filling the queue: the next track that is not blocked, else back to
  /// the start, mixed again in shuffle.
  pub fn advance(&mut self, blocked: &dyn Fn(&Track) -> bool) -> NextStep {
    self.repair();
    if let Some(next) = self.playable_from(self.after_current(), blocked) {
      return self.play_at(next);
    }
    // Everything is blocked: a blocked track is not restarted.
    if self.my_wave || self.playable_from(0, blocked).is_none() {
      return NextStep::Nothing;
    }
    self.new_round();
    self
      .playable_from(0, blocked)
      .map_or(NextStep::Nothing, |first| self.play_at(first))
  }

  fn playable_from(&self, start: usize, blocked: &dyn Fn(&Track) -> bool) -> Option<usize> {
    self
      .queue
      .iter()
      .enumerate()
      .skip(start)
      .find(|(_, track)| !blocked(track))
      .map(|(index, _)| index)
  }

  /// The queue starts over. In shuffle, mixed again with the recent half staying in the last half, so no
  /// track comes back before half of the queue.
  fn new_round(&mut self) {
    self.queue_history.clear();
    for place in &mut self.places {
      place.manual = false;
      place.asked.picked = false;
    }
    if !self.shuffle {
      return;
    }
    let len = self.queue.len();
    let mut order: Vec<usize> = (0..len).collect();
    let (older, recent) = order.split_at_mut(len - len / 2);
    self.draw(older);
    self.draw(recent);
    self.reorder(order);
  }

  /// The next `next` goes through the shuffled queue (not a radio top-up).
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

  /// Plays track `index`, chosen by a shuffle plugin: in shuffle it moves right after the current track,
  /// so that what was heard stays in front.
  pub fn play_picked(&mut self, index: usize) -> NextStep {
    self.repair();
    let len = self.queue.len();
    let to = self.index.map_or(0, |current| {
      if index > current {
        current + 1
      } else {
        current
      }
    });
    if !self.shuffle || index == to || index >= len || to >= len {
      return self.play_at(index);
    }
    let mut order: Vec<usize> = (0..len).collect();
    track_sort::move_item(&mut order, index, to);
    self.reorder(order);
    self.play_at(to)
  }

  /// Track imposed by the jam host: the queue does not change, `index` is its place in the queue.
  pub fn play_external(&mut self, track: Track, index: Option<usize>) {
    self.start(track, false);
    self.reset_places(index);
  }

  #[must_use]
  pub fn keep(&self) -> Kept {
    Kept {
      current: self.current.clone(),
      index: self.index,
      queue_history: self.queue_history.clone(),
      play_history: self.play_history.clone(),
    }
  }

  /// The track from before, not loaded. The queue may have changed meanwhile: the track is looked for again.
  pub fn give_back(&mut self, kept: Kept, platform: &str) {
    let found = kept.current.as_ref().and_then(|current| {
      let same = |track: &Track| track.is_same(current, platform);
      kept
        .index
        .filter(|&index| self.queue.get(index).is_some_and(same))
        .or_else(|| kept.index.and(self.queue.iter().position(same)))
    });
    self.index = found;
    self.queue_history = if found == kept.index {
      kept.queue_history
    } else {
      found.into_iter().collect()
    };
    self.queue_history.retain(|&index| index < self.queue.len());
    self.play_history = kept.play_history;
    self.current = kept.current;
    self.loading = false;
    self.token += 1;
    self.track_gen += 1;
  }

  /// Queue restored at launch: the track waits, without loading, for the resume to restart it.
  pub fn restore(&mut self, queue: Vec<Track>, index: Option<usize>, current: Option<Track>) {
    self.reset_places(index.filter(|&index| index < queue.len()));
    self.queue = queue;
    self.reset_order();
    self.play_history.clear();
    self.current = current;
    self.loading = false;
    self.token += 1;
    self.track_gen += 1;
  }

  /// What was saved of the restored queue beside its tracks. `ranks` and `manual` come from a file: what
  /// does not fit the queue is ignored. `true`: without ranks to trust, what follows was mixed again.
  pub fn restore_order(&mut self, shuffle: bool, ranks: &[u32], manual: usize) -> bool {
    self.repair();
    self.shuffle = shuffle;
    let len = self.queue.len();
    let start = self.after_current();
    if manual <= len - start {
      for place in self.places.iter_mut().skip(start).take(manual) {
        place.manual = true;
      }
    }
    if !shuffle {
      return false;
    }
    let mut seen = vec![false; len];
    let trusted = ranks.len() == len
      && ranks.iter().all(|&rank| {
        usize::try_from(rank)
          .ok()
          .and_then(|rank| seen.get_mut(rank))
          .is_some_and(|taken| !std::mem::replace(taken, true))
      });
    if trusted {
      for (place, &rank) in self.places.iter_mut().zip(ranks) {
        place.rank = rank;
      }
      return false;
    }
    let rest = start + self.pending_manual();
    self.mix_from(rest);
    rest + 1 < len
  }

  /// Ranks of the places `start..end`, for [`PlayerState::saved_ranks`] and change detection.
  pub fn ranks(&self, start: usize, end: usize) -> impl Iterator<Item = u32> {
    self
      .places
      .iter()
      .take(end)
      .skip(start)
      .map(|place| place.rank)
  }

  /// Original order of the places `start..end`, numbered from 0.
  #[must_use]
  pub fn saved_ranks(&self, start: usize, end: usize) -> Vec<u32> {
    let mut by_rank: Vec<(u32, usize)> = self.ranks(start, end).zip(0..).collect();
    by_rank.sort_unstable();
    let mut saved = vec![0; by_rank.len()];
    for (rank, (_, at)) in (0..).zip(by_rank) {
      if let Some(slot) = saved.get_mut(at) {
        *slot = rank;
      }
    }
    saved
  }

  /// Restarts the current track under a new token. `false` without a track.
  pub fn restart_current(&mut self) -> bool {
    let Some(track) = self.current.clone() else {
      return false;
    };
    let (track_gen, asked) = (self.track_gen, self.asked);
    self.start(track, true);
    self.track_gen = track_gen;
    self.asked = asked;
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
    self.radio_origin = Origin::Autoplay;
    self.append_page(found);
    self.radio = true;
    self.radio_gen = self.radio_gen.wrapping_add(1);
    self.play_at(start)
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
        self.asked_back(index);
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
      self.asked_back(index);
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
    self.asked_back(previous);
    self.queue_history = vec![previous];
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

  /// Enough of the current track has been heard to prepare the next one.
  #[must_use]
  pub(crate) fn prepare_due(&self) -> bool {
    self.prepared
  }

  /// The track [`PlayerState::advance`] will play; `None` at the end of the queue, where it is not known.
  #[must_use]
  pub fn upcoming(&self, blocked: &dyn Fn(&Track) -> bool) -> Option<&Track> {
    self
      .queue
      .iter()
      .skip(self.after_current())
      .find(|track| !blocked(track))
  }

  /// The track to preload now: the upcoming one once the preparation point is passed, then again each time
  /// another one takes its place.
  pub fn preload(&mut self, blocked: &dyn Fn(&Track) -> bool) -> Option<Track> {
    if !self.prepared {
      return None;
    }
    let next = self.upcoming(blocked)?;
    if self.preloaded.as_ref().is_some_and(|done| {
      done.id == next.id
        && done.url == next.url
        && done.path == next.path
        && done.platform == next.platform
    }) {
      return None;
    }
    let next = next.clone();
    self.preloaded = Some(next.clone());
    Some(next)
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
    self.repair();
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
    let mut position = 0;
    self.queue.retain(|_| {
      let keep = !removed.contains(&position);
      position += 1;
      keep
    });
    let mut position = 0;
    self.places.retain(|_| {
      let keep = !removed.contains(&position);
      position += 1;
      keep
    });
  }

  /// Drag and drop in the queue (`renderQueueView`). A track dropped among those added by hand and still
  /// waiting becomes one of them, a track taken out of them no longer is.
  pub fn move_in_queue(&mut self, from: usize, to: usize) {
    self.repair();
    let start = self.after_current();
    let was_waiting = (start..start + self.pending_manual()).contains(&from);
    if !track_sort::move_item(&mut self.queue, from, to) {
      return;
    }
    track_sort::move_item(&mut self.places, from, to);
    let remap = |index: usize| track_sort::remap_after_move(index, from, to);
    self.index = self.index.map(remap);
    for index in &mut self.queue_history {
      *index = remap(*index);
    }
    if self.index == Some(to) {
      return;
    }
    let start = self.after_current();
    let others = self
      .places
      .iter()
      .enumerate()
      .skip(start)
      .filter(|&(at, _)| at != to)
      .take_while(|(_, place)| place.manual)
      .count();
    // Right after the last of them, only one that already was among them stays.
    let end = start + others + usize::from(was_waiting);
    if let Some(place) = self.places.get_mut(to) {
      place.manual = (start..end).contains(&to);
    }
  }

  /// Takes out what follows the current track, was not added by hand and comes from where `from` says.
  pub fn take_upcoming(&mut self, from: impl Fn(Origin) -> bool) -> Vec<(Track, Asked)> {
    self.repair();
    let upcoming = self.after_current()..self.queue.len();
    let places: Vec<usize> = upcoming
      .filter(|&at| {
        let place = self.places.get(at);
        place.is_some_and(|place| !place.manual && from(place.asked.origin))
      })
      .collect();
    let taken = places
      .iter()
      .filter_map(|&at| Some((self.queue.get(at)?.clone(), self.places.get(at)?.asked)))
      .collect();
    self.remove_from_queue(&places);
    taken
  }

  /// What [`PlayerState::take_upcoming`] took goes back to the end of the queue.
  pub fn put_back(&mut self, taken: Vec<(Track, Asked)>) {
    let start = self.queue.len();
    let (tracks, asked): (Vec<Track>, Vec<Asked>) = taken.into_iter().unzip();
    self.append(tracks);
    for (place, asked) in self.places.iter_mut().skip(start).zip(asked) {
      place.asked = asked;
    }
  }

  /// First place that is neither heard, nor playing, nor added by hand.
  fn rest(&self) -> usize {
    self.after_current() + self.pending_manual()
  }

  /// What "Refresh" can change; `None` for a list that plays in its order.
  #[must_use]
  pub fn renewal(&self) -> Option<Renewal> {
    let rest = self.rest();
    let of_riff = |place: &Place| !place.manual && chosen_by_riff(place.asked.origin);
    if self.places.iter().skip(rest).any(of_riff) {
      return Some(Renewal::Songs);
    }
    (self.shuffle && rest.saturating_add(1) < self.queue.len()).then_some(Renewal::Draw)
  }

  fn saved_queue(&mut self) -> SavedQueue {
    self.repair();
    SavedQueue {
      queue: self.queue.clone(),
      places: self.places.clone(),
      rest: self.rest(),
      index: self.index,
      shuffle: self.shuffle,
      queue_gen: self.queue_gen,
    }
  }

  /// `tracks` take the place of the songs Riff chose and has not played yet. Returns the queue of before.
  pub fn renew(&mut self, tracks: Vec<Track>) -> SavedQueue {
    let saved = self.saved_queue();
    self.take_upcoming(chosen_by_riff);
    let start = self.queue.len();
    let origin = if self.radio {
      self.radio_origin
    } else {
      Origin::Autoplay
    };
    self.append_from(tracks, origin);
    if self.shuffle {
      self.mix_from(start);
    }
    saved
  }

  /// Another draw of what a shuffled list still has to play, never the same. Returns the queue of before.
  pub fn draw_again(&mut self) -> SavedQueue {
    let saved = self.saved_queue();
    self.redraw();
    if self.places == saved.places
      && let Some(rest) = saved
        .rest
        .checked_add(1)
        .filter(|&at| at < self.queue.len())
    {
      let order = (0..saved.rest)
        .chain(rest..self.queue.len())
        .chain([saved.rest]);
      self.reorder(order.collect());
    }
    saved
  }

  /// Gives back what waited before a refresh. What played and what was added by hand since stay. `false`: another
  /// list became the queue since, it is left alone.
  pub fn restore_queue(&mut self, saved: SavedQueue) -> bool {
    if self.queue_gen != saved.queue_gen {
      return false;
    }
    self.repair();
    // The shuffle was switched since: back to the order the places were saved in, then to the one wanted.
    let shuffle = self.shuffle;
    self.set_shuffle(saved.shuffle);
    // "Previous" since: what waits starts no earlier than it did.
    let start = if self.index < saved.index {
      saved.rest
    } else {
      self.rest()
    };
    self.queue.truncate(start);
    self.places.truncate(start);
    self.queue.extend(saved.queue.into_iter().skip(saved.rest));
    self
      .places
      .extend(saved.places.into_iter().skip(saved.rest));
    self.queue_history.retain(|&index| index < start);
    self.reordered = None;
    self.set_shuffle(shuffle);
    true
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
    player.set_shuffle(true);
    let mut last = "a".to_string();
    for id in drawn(&mut player, 500) {
      assert_ne!(id, last);
      last = id;
    }
  }

  #[test]
  fn shuffle_avoids_the_recent_half_of_the_queue() {
    let mut player = playing(&["a", "b", "c", "d"], 0);
    player.set_shuffle(true);
    let mut heard = vec!["a".to_string()];
    for _ in 0..200 {
      let next = played(&player.next(&none, true)).to_string();
      let recent: Vec<&String> = heard.iter().rev().take(2).collect();
      assert!(!recent.contains(&&next), "{recent:?} {next}");
      heard.push(next);
    }
  }

  /// Tracks played by `count` calls to `next`.
  fn drawn(player: &mut PlayerState, count: usize) -> Vec<String> {
    (0..count)
      .map(|_| played(&player.next(&none, true)).to_string())
      .collect()
  }

  fn numbered(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("{n:02}")).collect()
  }

  #[test]
  fn shuffle_plays_every_track_once_before_any_again() {
    let ids = numbered(30);
    let names: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut player = playing(&names, 7);
    player.set_shuffle(true);
    let mut round = drawn(&mut player, 29);
    round.push("07".to_string());
    round.sort();
    assert_eq!(round, ids);
    for _ in 0..5 {
      let mut round = drawn(&mut player, 30);
      round.sort();
      assert_eq!(round, ids);
    }
  }

  #[test]
  fn a_shuffle_round_follows_the_changes_of_the_queue() {
    let mut player = playing(&["a", "b", "c", "d", "e", "f"], 0);
    player.set_shuffle(true);
    let mut heard = vec!["a".to_string()];
    heard.extend(drawn(&mut player, 2));
    player.move_in_queue(0, 5);
    let gone = player
      .queue
      .iter()
      .position(|t| t.id.as_deref() == Some("a"));
    player.remove_from_queue(&[gone.unwrap()]);
    player.queue.push(track("g"));
    heard.extend(drawn(&mut player, 4));
    heard.sort();
    assert_eq!(heard, ["a", "b", "c", "d", "e", "f", "g"]);
  }

  #[test]
  fn a_new_list_starts_a_new_shuffle_round() {
    let mut player = playing(&["a", "b", "c"], 0);
    player.set_shuffle(true);
    drawn(&mut player, 2);
    player.play_list(track("d"), tracks(&["d", "e", "f"]), 0, "youtube");
    let mut round = drawn(&mut player, 2);
    round.sort();
    assert_eq!(round, ["e", "f"]);
  }

  #[test]
  fn shuffle_does_not_ask_for_autoplay_and_skips_blocked_tracks() {
    let mut player = playing(&["a", "b", "c"], 2);
    player.set_shuffle(true);
    let blocked = |t: &Track| t.id.as_deref() == Some("a");
    assert_eq!(played(&player.next(&blocked, true)), "b");
  }

  #[test]
  fn shuffle_with_only_blocked_tracks_does_nothing() {
    let mut player = playing(&["a"], 0);
    player.set_shuffle(true);
    assert_eq!(player.next(&|_| true, true), NextStep::Nothing);
  }

  #[test]
  fn shuffle_with_a_single_track_plays_it_again() {
    let mut player = playing(&["a"], 0);
    player.set_shuffle(true);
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
    assert_eq!(player.upcoming(&none).unwrap().id.as_deref(), Some("b"));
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

  fn queue_ids(player: &PlayerState) -> Vec<&str> {
    player
      .queue
      .iter()
      .map(|track| track.id.as_deref().unwrap())
      .collect()
  }

  const EIGHT: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];

  #[test]
  fn upcoming_is_always_what_plays_next_over_several_rounds_with_blocked_tracks() {
    let blocked = |t: &Track| matches!(t.id.as_deref(), Some("b" | "f"));
    for shuffle in [false, true] {
      let mut player = playing(&EIGHT, 0);
      player.set_shuffle(shuffle);
      let mut unknown = 0;
      for _ in 0..60 {
        let expected = player.upcoming(&blocked).map(|t| t.id.clone().unwrap());
        let next = played(&player.next(&blocked, false)).to_string();
        match expected {
          Some(expected) => assert_eq!(next, expected),
          None => unknown += 1,
        }
      }
      assert!(
        (8..=10).contains(&unknown),
        "only the ends of rounds: {unknown}"
      );
    }
  }

  #[test]
  fn shuffle_on_then_off_gives_back_the_order_around_the_same_track() {
    let mut player = playing(&EIGHT, 3);
    player.set_shuffle(true);
    assert_eq!(player.index, Some(0));
    assert_eq!(player.queue[0].id.as_deref(), Some("d"));
    assert_ne!(queue_ids(&player)[1..], ["a", "b", "c", "e", "f", "g", "h"]);
    player.set_shuffle(false);
    assert_eq!(queue_ids(&player), EIGHT);
    assert_eq!(player.index, Some(3));
    assert_eq!(player.queue_history, [3]);
  }

  #[test]
  fn shuffle_turned_on_midway_keeps_the_heard_tracks_behind() {
    let mut player = playing(&EIGHT, 2);
    drawn(&mut player, 2);
    player.set_shuffle(true);
    assert_eq!(queue_ids(&player)[..3], ["c", "d", "e"]);
    assert_eq!(player.index, Some(2));
    let mut rest = drawn(&mut player, 5);
    rest.sort();
    assert_eq!(rest, ["a", "b", "f", "g", "h"]);
  }

  #[test]
  fn added_tracks_play_in_their_order_before_the_rest_and_play_next_goes_first() {
    for shuffle in [false, true] {
      let mut player = playing(&EIGHT, 0);
      player.set_shuffle(shuffle);
      player.enqueue(tracks(&["q"]));
      player.enqueue(tracks(&["r", "s"]));
      player.insert_next(tracks(&["n"]));
      assert_eq!(player.pending_manual(), 4);
      assert_eq!(drawn(&mut player, 4), ["n", "q", "r", "s"]);
      assert_eq!(player.pending_manual(), 0);
      player.enqueue(tracks(&["t"]));
      assert_eq!(drawn(&mut player, 1), ["t"]);
    }
  }

  #[test]
  fn additions_waiting_when_the_shuffle_changes_still_come_first() {
    let mut player = playing(&EIGHT, 1);
    player.enqueue(tracks(&["q", "r"]));
    player.set_shuffle(true);
    assert_eq!(queue_ids(&player)[..3], ["b", "q", "r"]);
    player.insert_next(tracks(&["n"]));
    player.enqueue(tracks(&["s"]));
    player.set_shuffle(false);
    assert_eq!(
      queue_ids(&player),
      ["a", "b", "n", "q", "r", "s", "c", "d", "e", "f", "g", "h"]
    );
    assert_eq!(player.index, Some(1));
  }

  #[test]
  fn an_added_track_can_be_removed_or_moved_in_and_out_of_the_additions() {
    let mut player = playing(&["a", "b", "c", "d"], 0);
    player.enqueue(tracks(&["q", "r", "s"]));
    player.remove_from_queue(&[2]);
    assert_eq!(player.pending_manual(), 2);
    // Reordered among themselves: both stay additions.
    player.move_in_queue(1, 2);
    assert_eq!(player.pending_manual(), 2);
    // A track of the list dropped among them joins them.
    player.move_in_queue(3, 2);
    assert_eq!(queue_ids(&player), ["a", "s", "b", "q", "c", "d"]);
    assert_eq!(player.pending_manual(), 3);
    // Taken out, it is no longer one of them, even when brought back after them.
    player.move_in_queue(1, 5);
    assert_eq!(player.pending_manual(), 2);
    player.enqueue(tracks(&["t"]));
    assert_eq!(queue_ids(&player), ["a", "b", "q", "t", "c", "d", "s"]);
  }

  #[test]
  fn a_shuffled_list_starts_on_the_chosen_track_and_keeps_them_all() {
    let mut player = playing(&["z"], 0);
    player.set_shuffle(true);
    let list = tracks(&EIGHT);
    player.play_list(list[5].clone(), list, 5, P);
    assert_eq!(player.index, Some(0));
    assert_eq!(player.queue[0].id.as_deref(), Some("f"));
    assert_ne!(queue_ids(&player)[1..], ["a", "b", "c", "d", "e", "g", "h"]);
    assert_eq!(player.take_reorder(), None);
    player.set_shuffle(false);
    assert_eq!(queue_ids(&player), EIGHT);
  }

  #[test]
  fn jumping_to_a_place_leaves_the_order() {
    let mut player = playing(&EIGHT, 0);
    player.set_shuffle(true);
    let before = player.queue.clone();
    player.play_at(5);
    assert_eq!(player.queue, before);
    assert_eq!(player.index, Some(5));
  }

  #[test]
  fn radio_pages_are_mixed_among_themselves_in_shuffle() {
    let mut player = playing(&["a", "b", "c"], 0);
    player.radio = true;
    player.set_shuffle(true);
    let before: Vec<Track> = player.queue.clone();
    let page = numbered(20);
    let names: Vec<&str> = page.iter().map(String::as_str).collect();
    player.append_page(tracks(&names));
    assert_eq!(player.queue[..3], before[..]);
    let mut added: Vec<&str> = queue_ids(&player)[3..].to_vec();
    assert_ne!(added, names);
    added.sort_unstable();
    assert_eq!(added, names);
    player.set_shuffle(false);
    assert_eq!(queue_ids(&player)[..3], ["a", "b", "c"]);
    assert_eq!(queue_ids(&player)[3..], names);
  }

  #[test]
  fn a_single_track_in_shuffle_goes_right_after_the_current_one() {
    let mut player = playing(&EIGHT, 0);
    player.set_shuffle(true);
    player.play_single(track("x"), P);
    assert_eq!(player.index, Some(1));
    assert_eq!(player.queue.len(), 9);
  }

  #[test]
  fn a_picked_track_moves_after_the_current_one_and_the_reorder_is_told() {
    let mut player = playing(&EIGHT, 0);
    player.set_shuffle(true);
    drawn(&mut player, 3);
    player.take_reorder();
    for index in [0, 6] {
      let before = player.queue.clone();
      let picked = before[index].clone();
      let current = player.index.unwrap();
      assert_eq!(played(&player.play_picked(index)), picked.id.unwrap());
      let order = player.take_reorder().unwrap();
      let followed: Vec<Track> = order.iter().map(|&old| before[old].clone()).collect();
      assert_eq!(player.queue, followed);
      assert_eq!(player.index, Some(current + usize::from(index > current)));
    }
  }

  #[test]
  fn several_reorders_are_told_as_one() {
    let mut player = playing(&EIGHT, 4);
    let before = player.queue.clone();
    player.set_shuffle(true);
    player.play_picked(7);
    let order = player.take_reorder().unwrap();
    let followed: Vec<Track> = order.iter().map(|&old| before[old].clone()).collect();
    assert_eq!(player.queue, followed);
    assert_eq!(player.take_reorder(), None);
  }

  #[test]
  fn the_next_track_is_preloaded_again_only_when_another_one_follows() {
    let mut player = playing(&["a", "b", "c"], 0);
    let id = |track: Option<Track>| track.map(|track| track.id.unwrap());
    assert_eq!(player.preload(&none), None);
    player.position_changed(Duration::from_secs(6), 200.0, false);
    assert_eq!(id(player.preload(&none)).as_deref(), Some("b"));
    assert_eq!(player.preload(&none), None);
    player.enqueue(tracks(&["q"]));
    assert_eq!(id(player.preload(&none)).as_deref(), Some("q"));
    player.enqueue(tracks(&["r"]));
    assert_eq!(player.preload(&none), None);
    player.next(&none, false);
    assert_eq!(player.preload(&none), None);
  }

  #[test]
  fn a_queue_changed_behind_the_back_of_the_state_does_not_panic() {
    let mut player = playing(&EIGHT, 7);
    player.queue.truncate(2);
    player.set_shuffle(true);
    player.move_in_queue(0, 9);
    player.enqueue(tracks(&["q"]));
    player.queue.extend(tracks(&["r"]));
    player.set_shuffle(false);
    player.next(&none, false);
    assert_eq!(player.queue.len(), 4);
  }

  /// Twenty tracks in shuffle, the last one of the list current.
  fn mixed(seed: u64, notes: &[(usize, f64)]) -> PlayerState {
    let list: Vec<Track> = (0..20).map(|n| track(&n.to_string())).collect();
    let mut player = PlayerState::new(seed);
    player.shuffle = true;
    player.play_list(list[19].clone(), list, 19, P);
    noted(&mut player, notes);
    player
  }

  fn noted(player: &mut PlayerState, notes: &[(usize, f64)]) {
    let notes = notes
      .iter()
      .map(|&(n, note)| (song_id(&track(&n.to_string()), P), note));
    player.set_notes(notes.collect(), P);
  }

  fn place_of(player: &PlayerState, n: usize) -> usize {
    let id = n.to_string();
    let ids = queue_ids(player);
    ids.iter().position(|&at| at == id).unwrap()
  }

  fn spread() -> Vec<(usize, f64)> {
    (0..20).map(|n| (n, n as f64 / 4.0 - 2.5)).collect()
  }

  #[test]
  fn every_track_plays_once_a_round_whatever_the_notes() {
    let mut player = mixed(7, &spread());
    player.redraw();
    let mut heard = vec![player.current.as_ref().unwrap().id.clone().unwrap()];
    for _ in 0..19 {
      heard.push(played(&player.next(&none, false)).to_string());
    }
    for _ in 0..4 {
      heard.sort_unstable();
      heard.dedup();
      assert_eq!(heard.len(), 20);
      heard = (0..20)
        .map(|_| played(&player.next(&none, false)).to_string())
        .collect();
    }
  }

  #[test]
  fn a_well_noted_track_comes_early_far_more_often_than_a_badly_noted_one() {
    let (mut good, mut bad) = (0, 0);
    for seed in 0..200 {
      let mut player = mixed(seed * 2 + 1, &[(0, 3.0), (1, -3.0), (2, 0.0)]);
      player.redraw();
      good += u32::from(place_of(&player, 0) <= 5);
      bad += u32::from(place_of(&player, 1) <= 5);
    }
    assert!(good > 100 && bad < 30, "{good} {bad}");
  }

  #[test]
  fn tracks_heard_a_moment_ago_come_last_in_any_order() {
    let mut orders = HashSet::new();
    for seed in 0..50 {
      let gone = [(2, f64::NEG_INFINITY), (3, f64::NEG_INFINITY), (4, -8.0)];
      let mut player = mixed(seed * 2 + 1, &gone);
      player.redraw();
      let last = queue_ids(&player)[18..].join(" ");
      assert!(last == "2 3" || last == "3 2", "{last}");
      orders.insert(last);
    }
    assert_eq!(orders.len(), 2);
  }

  #[test]
  fn without_any_note_of_the_queue_the_draw_is_the_plain_one() {
    let mut player = mixed(42, &[(77, 3.0)]);
    let mut plain = player.clone();
    player.redraw();
    let mut rest: Vec<String> = queue_ids(&plain)[1..]
      .iter()
      .map(ToString::to_string)
      .collect();
    plain.shuffle_list(&mut rest);
    assert_eq!(queue_ids(&player)[1..], rest);
  }

  #[test]
  fn a_redraw_keeps_the_heard_and_the_added_tracks_and_the_original_order() {
    let mut player = mixed(5, &spread());
    player.next(&none, false);
    player.next(&none, false);
    player.insert_next(vec![track("x")]);
    let before: Vec<String> = queue_ids(&player)[..4]
      .iter()
      .map(ToString::to_string)
      .collect();
    let history = player.queue_history.clone();
    player.redraw();
    assert_eq!(queue_ids(&player)[..4], before);
    assert_eq!((player.index, player.pending_manual()), (Some(2), 1));
    assert_eq!(player.queue_history, history);
    assert!(player.take_reorder().is_some());
    player.set_shuffle(false);
    let original: Vec<&str> = queue_ids(&player)
      .into_iter()
      .filter(|&id| id != "x")
      .collect();
    let list: Vec<String> = (0..20).map(|n| n.to_string()).collect();
    assert_eq!(original, list);
  }

  #[test]
  fn a_noted_round_brings_no_track_back_before_half_of_the_queue() {
    let notes: Vec<(usize, f64)> = (0..20)
      .map(|n| (n, if n < 10 { 6.0 } else { -6.0 }))
      .collect();
    let mut player = mixed(9, &notes);
    let mut heard = vec![player.current.as_ref().unwrap().id.clone().unwrap()];
    for _ in 0..100 {
      heard.push(played(&player.next(&none, false)).to_string());
    }
    for (at, id) in heard.iter().enumerate() {
      let next = heard.iter().skip(at + 1).position(|other| other == id);
      assert!(next.is_none_or(|gap| gap + 1 >= 10), "{id} at {at}");
    }
  }

  #[test]
  fn notes_as_spread_as_real_ones_still_leave_two_mixes_different() {
    let list: Vec<Track> = (0..201).map(|n| track(&n.to_string())).collect();
    let mut player = PlayerState::new(11);
    // Normal notes of standard deviation 1.75 (Box-Muller).
    let mut uniform = || (player.random_below(1_000_000) as f64 + 0.5) / 1e6;
    let notes: Vec<(usize, f64)> = (0..200)
      .map(|n| {
        let radius = (-2.0 * uniform().ln()).sqrt();
        (n, 1.75 * radius * (std::f64::consts::TAU * uniform()).cos())
      })
      .collect();
    player.shuffle = true;
    player.play_list(list[200].clone(), list, 200, P);
    noted(&mut player, &notes);
    let mut top = || -> HashSet<String> {
      player.redraw();
      let ids = queue_ids(&player);
      ids[1..21].iter().map(ToString::to_string).collect()
    };
    let common: usize = (0..50).map(|_| top().intersection(&top()).count()).sum();
    // Twenty by fifty: between 15 and 35 %.
    assert!((150..=350).contains(&common), "{common}");
  }

  #[test]
  fn hostile_notes_and_lengths_still_give_a_permutation() {
    let mut random = PlayerState::new(3);
    let mut uniform = || (random.random_below(1000) as f64 + 0.5) / 1000.0;
    let odd = [
      f64::NAN,
      f64::INFINITY,
      f64::NEG_INFINITY,
      f64::MAX,
      f64::MIN,
    ];
    for len in [0, 1, 2, 5000] {
      let notes: Vec<Option<f64>> = (0..len).map(|n| odd.get(n % 7).copied()).collect();
      let mut order = weighted_order(&notes, &mut uniform);
      order.sort_unstable();
      assert!(order.iter().copied().eq(0..len));
    }
    let mut player = mixed(3, &[(0, f64::NAN), (1, f64::INFINITY)]);
    let mut plain = player.clone();
    plain.set_notes(HashMap::new(), P);
    player.redraw();
    plain.redraw();
    assert_eq!(queue_ids(&player), queue_ids(&plain), "as good as absent");
    let mut empty = PlayerState::new(1);
    empty.redraw();
    let mut single = playing(&["a"], 0);
    single.redraw();
    assert_eq!(queue_ids(&single), ["a"]);
  }

  #[test]
  fn what_follows_is_fresh_only_after_the_shuffle_mixed_it() {
    let mut player = playing(&EIGHT, 0);
    assert!(!player.take_fresh_mix());
    player.set_shuffle(true);
    assert!(player.take_fresh_mix());
    assert!(!player.take_fresh_mix());
    let list = tracks(&EIGHT);
    player.play_list(list[2].clone(), list.clone(), 2, P);
    assert!(player.take_fresh_mix());
    player.play_list(list[2].clone(), list.clone(), 2, P);
    player.set_shuffle(false);
    assert!(!player.take_fresh_mix());
    player.set_shuffle(true);
    player.restore(list.clone(), Some(0), Some(list[0].clone()));
    assert!(!player.take_fresh_mix());
    player.restore_order(true, &[], 0);
    player.mirror_shuffle(false);
    player.mirror_shuffle(true);
    player.mirror_queue(list, Some(0));
    assert!(!player.take_fresh_mix());
    let mut single = playing(&["a", "b"], 0);
    single.set_shuffle(true);
    assert!(!single.take_fresh_mix(), "nothing to draw");
  }
}
