//! The game. It plays a masked track: the bar, Discord, the media session, the lyrics and the plugins only
//! ever see that one. The real source is kept here and given back in one place, [`App::resolve_effect`].

use super::{
  Draw, EXTRACT, EXTRACTS, MAX_FAILURES, REVEAL, Refusal, answers, draw, points, start_of,
};
use crate::app::{App, Effect, Message};
use crate::player::Kept;
use crate::screens::Screen;
use crate::stream::{needs_youtube_lookup, video_of};
use crate::ui::{ListRef, UiMessage};
use crate::update::{toast_effect, toast_effect_kind};
use crate::user_data::Track;
use crate::widgets::toast::ToastKind;
use riff_audio::{AudioError, Event as AudioEvent};
use std::collections::HashMap;
use std::time::Duration;

/// Platform of the masked track: no real one is ever called so.
pub const MASK_PLATFORM: &str = "blind";
/// Refusal of an action that would name, keep or move the hidden track.
const UNAVAILABLE: &str = "Not available during a blind test";
/// A first position this far from the start means the engine could not seek there.
const START_TOLERANCE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub enum BlindMessage {
  Start(Box<ListRef>),
  Answer(usize),
  /// Video found for the candidate `index` of the game `game`.
  Found {
    game: u64,
    index: usize,
    video: Option<String>,
  },
  /// End of the reveal of a track that stopped before it.
  RevealOver {
    game: u64,
    round: usize,
  },
  Stop,
  PlayAgain,
  Close,
  /// Back to the page of the game.
  Show,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
  /// The extract is not heard yet.
  Preparing,
  Playing,
  Reveal,
  Finished,
}

/// One of the four answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
  pub title: String,
  pub artist: String,
}

/// A revealed extract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
  pub answer: Choice,
  pub right: bool,
  pub gained: u32,
}

/// Source of a candidate.
#[derive(Debug, Clone, PartialEq)]
enum Source {
  /// Its video is being searched for.
  Asked,
  Ready(Box<Track>),
  Missing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlindTest {
  /// Lookups and timers of an earlier game are dropped.
  pub game: u64,
  /// What "Play again" plays again.
  pub list: ListRef,
  pub name: String,
  pub phase: Phase,
  draw: Draw,
  /// Candidates of the extracts, then those that replace one.
  plan: Vec<usize>,
  reserve: Vec<usize>,
  sources: HashMap<usize, Source>,
  /// Extract played, from 0.
  pub round: usize,
  pub choices: Vec<Choice>,
  /// Place of the right answer in `choices`.
  right: Option<usize>,
  pub picked: Option<usize>,
  picked_after: Duration,
  pub gained: u32,
  /// Cover of the right answer, shown from the reveal.
  pub cover: Option<String>,
  start: Duration,
  origin: Duration,
  /// Of the extract, as heard.
  pub elapsed: Duration,
  reveal_from: Duration,
  pub score: u32,
  pub outcomes: Vec<Outcome>,
  failures: u32,
  /// What the player held before the game.
  kept: Option<(Kept, Duration)>,
}

impl BlindTest {
  #[must_use]
  pub fn total(&self) -> usize {
    self.plan.len()
  }

  /// Place of the right answer, once revealed.
  #[must_use]
  pub fn revealed(&self) -> Option<usize> {
    self
      .right
      .filter(|_| matches!(self.phase, Phase::Reveal | Phase::Finished))
  }

  fn candidate(&self) -> Option<usize> {
    self.plan.get(self.round).copied()
  }

  fn track(&self, index: usize) -> Option<&Track> {
    self.draw.pool.get(index).map(|c| &c.track)
  }
}

#[must_use]
pub fn is_masked(track: &Track) -> bool {
  track.platform.as_deref() == Some(MASK_PLATFORM)
}

/// The one video to resolve, without any name.
fn video_source(video: &str) -> Track {
  Track {
    id: Some(video.to_string()),
    url: Some(format!("https://www.youtube.com/watch?v={video}")),
    platform: Some("ytmusic".to_string()),
    ..Track::default()
  }
}

/// `track` without what names it.
fn nameless(track: &Track) -> Track {
  let mut bare = Track {
    id: track.id.clone(),
    url: track.url.clone(),
    path: track.path.clone(),
    platform: track.platform.clone(),
    is_cached: track.is_cached,
    ..Track::default()
  };
  if let Some(file) = track.extra.get("filePath") {
    bare.extra.insert("filePath".to_string(), file.clone());
  }
  bare
}

impl App {
  /// A game is under way: its page stays after it, with the score.
  #[must_use]
  pub fn blind_active(&self) -> bool {
    self
      .blind
      .as_ref()
      .is_some_and(|game| game.phase != Phase::Finished)
  }

  /// Toast of an action a game refuses.
  pub(crate) fn blind_unavailable(&self) -> Option<Vec<Effect>> {
    self
      .blind_active()
      .then(|| vec![toast_effect(&self.i18n.t(UNAVAILABLE))])
  }

  /// Position and duration shown while a game plays: those of the extract. Those of the track would name it.
  #[must_use]
  pub fn blind_clock(&self) -> Option<(Duration, Duration)> {
    let game = self.blind.as_ref().filter(|_| self.blind_active())?;
    Some((game.elapsed.min(EXTRACT), EXTRACT))
  }

  /// Where the extract being played begins in its track, for the drive bench.
  #[must_use]
  pub fn blind_start_of_extract(&self) -> Option<Duration> {
    self
      .blind
      .as_ref()
      .filter(|_| self.blind_active())
      .map(|game| game.start)
  }

  /// The source to resolve in place of the masked `track`, and the real track.
  pub(crate) fn blind_source(&self, track: &Track) -> Option<(Track, &Track)> {
    if !is_masked(track) {
      return None;
    }
    let game = self.blind.as_ref()?;
    let index = game.candidate()?;
    let real = game.track(index)?;
    let source = match game.sources.get(&index) {
      Some(Source::Ready(source)) => (**source).clone(),
      _ => self.direct_source(real)?,
    };
    Some((source, real))
  }

  /// Source that needs no search. `None`: the video has to be found first.
  fn direct_source(&self, track: &Track) -> Option<Track> {
    let platform = &self.data.platform;
    if track.is_local() || track.is_cached || self.offline_has(track) {
      return Some(nameless(track));
    }
    if let Some(video) = video_of(track, platform) {
      return Some(video_source(&video));
    }
    (!needs_youtube_lookup(track, platform)).then(|| nameless(track))
  }

  pub(crate) fn update_blind(&mut self, message: BlindMessage) -> Vec<Effect> {
    match message {
      BlindMessage::Start(list) => self.blind_start(*list),
      BlindMessage::Answer(choice) => self.blind_answer(choice),
      BlindMessage::Found { game, index, video } => self.blind_found(game, index, video),
      BlindMessage::RevealOver { game, round } => {
        let due = self.blind.as_ref().is_some_and(|current| {
          current.game == game && current.round == round && current.phase == Phase::Reveal
        });
        if due { self.blind_next() } else { Vec::new() }
      }
      BlindMessage::Stop => {
        if self.blind_active() {
          self.blind_finish()
        } else {
          Vec::new()
        }
      }
      BlindMessage::PlayAgain => match &self.blind {
        Some(game) if game.phase == Phase::Finished => {
          let list = game.list.clone();
          self.blind_start(list)
        }
        _ => Vec::new(),
      },
      BlindMessage::Close => {
        if self.blind_active() {
          return Vec::new();
        }
        self.blind = None;
        if self.screen == Screen::BlindTest {
          return self.dispatch(Message::Back);
        }
        Vec::new()
      }
      BlindMessage::Show => {
        if self.blind.is_none() {
          return Vec::new();
        }
        self.close_expanded();
        self.dispatch(Message::Navigate(Screen::BlindTest))
      }
    }
  }

  /// Name and tracks of a list a game can be played on.
  fn blind_list(&mut self, list: &ListRef) -> Option<(String, Vec<Track>, Vec<Effect>)> {
    match list {
      ListRef::Playlist(id) => {
        let effects = if self.data.is_smart(id) {
          self.refresh_rule_lists()
        } else {
          Vec::new()
        };
        let playlist = self.data.playlist(id)?;
        let name = playlist.name.clone().unwrap_or_default();
        Some((name, playlist.tracks.clone(), effects))
      }
      ListRef::Liked => {
        let name = self
          .data
          .liked_name
          .clone()
          .unwrap_or_else(|| self.i18n.t("Liked songs"));
        Some((name, self.data.favorites.clone(), Vec::new()))
      }
      _ => None,
    }
  }

  fn blind_start(&mut self, list: ListRef) -> Vec<Effect> {
    if let Some(refused) = self.jam_unavailable() {
      return refused;
    }
    if self.blind_active() {
      return self.update_blind(BlindMessage::Show);
    }
    let Some((name, tracks, mut effects)) = self.blind_list(&list) else {
      return Vec::new();
    };
    let data = &self.data;
    let player = &mut self.player;
    let drawn = draw(&tracks, &|track| data.is_blocked(track), &mut |bound| {
      player.random_below(bound)
    });
    let drawn = match drawn {
      Ok(drawn) => drawn,
      Err(refusal) => {
        effects.push(toast_effect(&self.i18n.t(match refusal {
          Refusal::FewArtists => "This playlist needs at least 4 different artists",
          Refusal::FewTracks => "This playlist needs at least 4 playable tracks",
        })));
        return effects;
      }
    };
    let mut plan = drawn.order.clone();
    let reserve = plan.split_off(plan.len().min(EXTRACTS));
    let position = self.resume_position();
    self.resume_cancel();
    let kept = self.player.keep();
    self.blind = Some(Box::new(BlindTest {
      game: self.next_unique(),
      list,
      name,
      phase: Phase::Preparing,
      draw: drawn,
      plan,
      reserve,
      sources: HashMap::new(),
      round: 0,
      choices: Vec::new(),
      right: None,
      picked: None,
      picked_after: Duration::ZERO,
      gained: 0,
      cover: None,
      start: Duration::ZERO,
      origin: Duration::ZERO,
      elapsed: Duration::ZERO,
      reveal_from: Duration::ZERO,
      score: 0,
      outcomes: Vec::new(),
      failures: 0,
      kept: Some((kept, position)),
    }));
    effects.extend(self.update_blind(BlindMessage::Show));
    effects.extend(self.blind_round());
    effects
  }

  /// Plays the masked track of the current extract.
  fn blind_round(&mut self) -> Vec<Effect> {
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    let Some(index) = game.candidate() else {
      return self.blind_finish();
    };
    let player = &mut self.player;
    let four = answers(&game.draw.pool, index, &mut |bound| {
      player.random_below(bound)
    });
    let Some(four) = four else {
      return self.blind_finish();
    };
    game.choices = four
      .iter()
      .filter_map(|&i| game.draw.pool.get(i))
      .map(|candidate| Choice {
        title: candidate.track.title_text().to_string(),
        artist: candidate.track.artist_text(),
      })
      .collect();
    game.right = four.iter().position(|&i| i == index);
    game.phase = Phase::Preparing;
    game.picked = None;
    game.gained = 0;
    game.cover = None;
    game.elapsed = Duration::ZERO;
    game.start = game.track(index).map_or(Duration::ZERO, start_of);
    let n = game.round + 1;
    let total = game.total();
    let play_history = game
      .kept
      .as_ref()
      .map(|(kept, _)| kept.play_history.clone())
      .unwrap_or_default();
    let masked = self.blind_mask(n, total);
    self.player.play_external(masked, None);
    self.player.play_history = play_history;
    self.start_current(None)
  }

  fn blind_mask(&self, n: usize, total: usize) -> Track {
    Track {
      id: Some(format!("blind_{n}")),
      title: Some(self.i18n.t("Blind test")),
      artist: Some(
        self
          .i18n
          .t("Extract {n} of {total}")
          .replace("{n}", &n.to_string())
          .replace("{total}", &total.to_string()),
      ),
      platform: Some(MASK_PLATFORM.to_string()),
      ..Track::default()
    }
  }

  /// [`App::begin_current`] of the masked track: no history, no listen, no lyrics, no cover, no radio.
  pub(crate) fn blind_begin(&mut self, playing: bool) -> Vec<Effect> {
    self.history_added = None;
    self.advanced_paused = false;
    self.resume_cancel();
    self.jam_on_start(false);
    self.playback = crate::app::playback_reset(&self.playback);
    self.player.crossfade_pending = false;
    self.ui.waiting_crossfade = None;
    self.ui.autoplay_found = None;
    self.ui.autoplay_loading = false;
    self.ui.autoplay_waiting = false;
    self.ui.radio_waiting = false;
    let mut effects = vec![self.state_effect(false)];
    if !playing {
      effects.push(Effect::AudioPause);
    }
    effects.extend(self.sync_track_sound());
    if self.lyrics.vocals_lowered.is_some() {
      effects.extend(self.restore_vocals());
    }
    self.drop_lyrics();
    effects.extend(self.blind_load());
    effects
  }

  /// Resolves the masked track, or searches for its video first.
  fn blind_load(&mut self) -> Vec<Effect> {
    let Some(masked) = self.player.current.clone() else {
      return Vec::new();
    };
    let Some(index) = self.blind.as_ref().and_then(|game| game.candidate()) else {
      return Vec::new();
    };
    if self.blind_source(&masked).is_some() {
      let start = self
        .blind
        .as_ref()
        .map_or(Duration::ZERO, |game| game.start);
      return vec![self.resolve_effect(&masked, start, None, false)];
    }
    match self
      .blind
      .as_ref()
      .and_then(|game| game.sources.get(&index))
    {
      Some(Source::Missing) => self.blind_fail(),
      Some(_) => Vec::new(),
      None => self.blind_lookup(index).into_iter().collect(),
    }
  }

  /// Asks for the video of a candidate, once.
  fn blind_lookup(&mut self, index: usize) -> Option<Effect> {
    let game = self.blind.as_mut()?;
    if game.sources.contains_key(&index) {
      return None;
    }
    let track = game.draw.pool.get(index)?.track.clone();
    game.sources.insert(index, Source::Asked);
    Some(Effect::BlindLookup {
      game: game.game,
      index,
      track: Box::new(track),
    })
  }

  fn blind_found(&mut self, id: u64, index: usize, video: Option<String>) -> Vec<Effect> {
    if !self.blind_active() {
      return Vec::new();
    }
    let Some(game) = self.blind.as_mut().filter(|game| game.game == id) else {
      return Vec::new();
    };
    if game.sources.get(&index) != Some(&Source::Asked) {
      return Vec::new();
    }
    let source = video
      .filter(|id| crate::user_data::is_youtube_id(id))
      .map_or(Source::Missing, |video| {
        Source::Ready(Box::new(video_source(&video)))
      });
    game.sources.insert(index, source);
    if game.candidate() == Some(index) {
      // Waiting for it: nothing else asked for this extract to load.
      if game.phase == Phase::Preparing && self.player.loading {
        return self.blind_load();
      }
    } else if game.plan.get(game.round + 1) == Some(&index) {
      return self.blind_prefetch().into_iter().collect();
    }
    Vec::new()
  }

  /// Searches for the next extract, or fills the cache of its stream.
  fn blind_prefetch(&mut self) -> Option<Effect> {
    let game = self.blind.as_ref()?;
    let index = *game.plan.get(game.round + 1)?;
    let source = match game.sources.get(&index) {
      Some(Source::Ready(source)) => (**source).clone(),
      Some(_) => return None,
      None => {
        let real = game.track(index)?;
        match self.direct_source(real) {
          Some(source) => source,
          None => return self.blind_lookup(index),
        }
      }
    };
    (!source.is_local() && !source.is_cached)
      .then(|| crate::update::prefetch_effect(&source, &self.data.platform))
  }

  /// Engine events during a game. `None`: the usual handling.
  pub(crate) fn blind_audio(&mut self, event: &AudioEvent) -> Option<Vec<Effect>> {
    match event {
      AudioEvent::Position(_) | AudioEvent::Ended if self.player.loading => Some(Vec::new()),
      AudioEvent::Position(position) => {
        self.playback.apply(AudioEvent::Position(*position));
        self.jam_on_position();
        let mut effects: Vec<Effect> = self.jam_guest_position(*position).into_iter().collect();
        effects.extend(self.blind_position(*position));
        Some(effects)
      }
      AudioEvent::Ended => {
        self.playback.apply(AudioEvent::Ended);
        Some(self.blind_cut())
      }
      // A lost device is recovered like for any track.
      AudioEvent::Error(AudioError::NoDevice | AudioError::Stopped) => None,
      AudioEvent::Error(error) => {
        tracing::warn!(error = %riff_core::logging::redact_urls(&error.to_string()), "blind test: extract lost");
        self.player.loading = false;
        self.playback.is_playing = false;
        Some(self.blind_cut())
      }
      _ => None,
    }
  }

  fn blind_position(&mut self, position: Duration) -> Vec<Effect> {
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    let mut effects = Vec::new();
    if game.phase == Phase::Preparing {
      game.phase = Phase::Playing;
      game.failures = 0;
      game.origin = if position.abs_diff(game.start) > START_TOLERANCE {
        position
      } else {
        game.start
      };
      effects.extend(self.blind_prefetch());
    }
    let Some(game) = self.blind.as_mut() else {
      return effects;
    };
    match game.phase {
      Phase::Playing => {
        game.elapsed = position.saturating_sub(game.origin);
        if game.elapsed >= EXTRACT {
          effects.extend(self.blind_reveal(position));
        }
      }
      Phase::Reveal if position.saturating_sub(game.reveal_from) >= REVEAL => {
        effects.extend(self.blind_next());
      }
      _ => {}
    }
    effects
  }

  /// The track stopped by itself: the end of the extract, without positions to time the reveal.
  fn blind_cut(&mut self) -> Vec<Effect> {
    let Some(game) = self.blind.as_ref() else {
      return Vec::new();
    };
    let (id, round) = (game.game, game.round);
    let mut effects = match game.phase {
      // Never heard: this one cannot be played.
      Phase::Preparing => return self.blind_fail(),
      Phase::Playing => self.blind_reveal(self.playback.position),
      Phase::Reveal => Vec::new(),
      Phase::Finished => return Vec::new(),
    };
    effects.push(Effect::BlindTimer { game: id, round });
    effects
  }

  fn blind_answer(&mut self, choice: usize) -> Vec<Effect> {
    let position = self.playback.position;
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    if game.phase != Phase::Playing || game.picked.is_some() || choice >= game.choices.len() {
      return Vec::new();
    }
    game.picked = Some(choice);
    game.picked_after = game.elapsed;
    self.blind_reveal(position)
  }

  fn blind_reveal(&mut self, at: Duration) -> Vec<Effect> {
    let Some(game) = self.blind.as_ref() else {
      return Vec::new();
    };
    let cover = game
      .candidate()
      .and_then(|index| game.track(index))
      .and_then(|track| self.cover_of(track));
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    let right = game.picked.is_some() && game.picked == game.right;
    game.phase = Phase::Reveal;
    game.reveal_from = at;
    game.cover = cover;
    game.gained = points(right, game.picked_after);
    game.score = game.score.saturating_add(game.gained);
    if let Some(answer) = game.right.and_then(|place| game.choices.get(place)) {
      game.outcomes.push(Outcome {
        answer: answer.clone(),
        right,
        gained: game.gained,
      });
    }
    Vec::new()
  }

  fn blind_next(&mut self) -> Vec<Effect> {
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    game.round += 1;
    if game.round >= game.total() {
      return self.blind_finish();
    }
    self.blind_round()
  }

  /// The extract cannot be played: a track of the reserve takes its place.
  pub(crate) fn blind_fail(&mut self) -> Vec<Effect> {
    self.player.loading = false;
    self.playback.is_playing = false;
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    game.failures += 1;
    if game.failures >= MAX_FAILURES {
      let mut effects = self.blind_finish();
      effects.push(toast_effect_kind(
        &self
          .i18n
          .t("The extracts could not be played: blind test over"),
        ToastKind::Error,
      ));
      return effects;
    }
    if game.reserve.is_empty() {
      if game.round < game.plan.len() {
        game.plan.remove(game.round);
      }
    } else {
      let spare = game.reserve.remove(0);
      if let Some(slot) = game.plan.get_mut(game.round) {
        *slot = spare;
      }
    }
    if game.round >= game.plan.len() {
      return self.blind_finish();
    }
    self.blind_round()
  }

  /// End of the game: the queue, the track and the position from before come back, paused.
  pub(crate) fn blind_finish(&mut self) -> Vec<Effect> {
    let Some(game) = self.blind.as_mut() else {
      return Vec::new();
    };
    game.phase = Phase::Finished;
    let Some((kept, position)) = game.kept.take() else {
      return Vec::new();
    };
    self.player.give_back(kept, &self.data.platform);
    self.playback = crate::app::playback_reset(&self.playback);
    let mut effects = vec![Effect::AudioPause];
    effects.extend(self.sync_track_sound());
    if self.player.current.is_some() {
      self.playback.position = position;
      // In a jam the resume does not run: the track then starts from its beginning.
      if self.jam.is_none() {
        self.resume_arm(position);
      }
      effects.extend(self.load_lyrics());
    }
    effects.push(self.state_effect(false));
    effects
  }

  /// Something else plays: the game is over, and what was before it is not brought back.
  pub(crate) fn blind_abort(&mut self) {
    let Some(game) = self.blind.as_mut() else {
      return;
    };
    game.phase = Phase::Finished;
    game.kept = None;
    self.player.play_history.retain(|track| !is_masked(track));
  }

  /// The click on the title of the bar, or on its artist line, goes to the game.
  pub(crate) fn blind_link(&self, message: &UiMessage) -> bool {
    self.blind_active()
      && match message {
        UiMessage::ExpandPlayer => true,
        UiMessage::OpenArtist(name) => self
          .player
          .current
          .as_ref()
          .filter(|track| is_masked(track))
          .is_some_and(|track| track.artist.as_deref() == Some(name.as_str())),
        _ => false,
      }
  }
}

#[cfg(test)]
#[path = "game_tests.rs"]
mod tests;
