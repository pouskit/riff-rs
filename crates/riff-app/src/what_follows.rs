//! What plays after a list, and the endless radio of "For you".

use crate::app::{App, Effect};
use crate::library::split_artists;
use crate::listen_log::ListenLog;
use crate::player::{Asked, Renewal};
use crate::prefs::FOR_YOU;
use crate::taste::{NEXT, Songs, Wanted, song_id};
use crate::ui::ReplyTag;
use crate::undo::Undo;
use crate::update::{post_json, toast_effect};
use crate::user_data::Track;
use riff_taste::{Engine, Now, Origin, Pick, SongId, Usage, WorldId, spread};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

const PLACES: usize = 24;
/// Fewer songs than this after a list: the radio of its last song does better.
const ENOUGH: usize = 5;
/// Songs at the end of the queue that are not proposed again.
const HIDDEN: usize = 200;
/// Songs of Riff skipped in a row before it changes world.
const SKIPS: usize = 3;
/// How the page of a song radio is sorted.
const DAMPING: f64 = 8.0;
const HALF_LIFE_DAYS: f64 = 30.0;
const LOOKED_BACK_DAYS: f64 = 60.0;
/// Seconds under which a listen is a skip, and says nothing for its artist.
const HEARD: u32 = 30;

/// What the songs asked of the engine are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Goal {
  /// The end of a list, on the track of this generation.
  ListEnd(u64),
  /// More of the radio of this generation.
  Refill(u64),
  /// "Refresh" of the queue of this generation.
  Renew(u64),
}

/// What was taken out of the queue for another world, until the engine answers.
#[derive(Debug, Clone)]
struct Left {
  radio: u64,
  /// The songs skipped.
  songs: Vec<SongId>,
  removed: Vec<(Track, Asked)>,
}

/// Where what follows stands.
#[derive(Debug, Clone, Default)]
pub struct Next {
  asked: Option<Goal>,
  /// Another draw for each question.
  draw: u32,
  /// Songs of Riff skipped in a row.
  skips: Vec<SongId>,
  left: Option<Left>,
  /// The few songs of the engine, while the radio of the current song is asked for.
  spare: Vec<Track>,
  /// Generation of the queue whose other songs are on their way, asked by "Refresh".
  renewing: Option<u64>,
  /// Row of "Next up" just asked to play: the list does not move under the pointer.
  pub(crate) jumped: Option<usize>,
}

impl Next {
  /// Another queue, or a choice by hand: nothing skipped counts any more.
  pub(crate) fn forget_skips(&mut self) {
    self.skips.clear();
  }

  /// The songs of the engine kept in case the radio finds nothing.
  pub(crate) fn take_spare(&mut self) -> Vec<Track> {
    std::mem::take(&mut self.spare)
  }
}

impl App {
  /// Asks the engine for what follows. `false`: it will not answer.
  pub(crate) fn ask_next(&mut self, goal: Goal) -> bool {
    let platform = &self.data.platform;
    let tail = self.player.queue.len().saturating_sub(HIDDEN);
    let hidden = self.player.queue[tail..]
      .iter()
      .map(|track| song_id(track, platform))
      .collect();
    let leave = self
      .ui
      .next
      .left
      .as_ref()
      .filter(|left| goal == Goal::Refill(left.radio))
      .map_or_else(Vec::new, |left| left.songs.clone());
    self.ui.next.draw = self.ui.next.draw.wrapping_add(1);
    let wanted = Wanted {
      places: PLACES,
      usage: Usage::Next,
      songs: Songs::Both { leave },
      hidden,
      discover: self.discovers(),
      draw: self.ui.next.draw,
    };
    let asked = self.ask_taste(NEXT, wanted);
    self.ui.next.asked = asked.then_some(goal);
    asked
  }

  /// The discovery mode counts only while its button, in "For you", is shown.
  fn discovers(&self) -> bool {
    self.data.discovery && self.home_section_shown(FOR_YOU)
  }

  /// The engine has answered what follows the current song, or never will.
  pub(crate) fn next_answered(&mut self, answered: bool) -> Vec<Effect> {
    let Some(goal) = self.ui.next.asked.take() else {
      return Vec::new();
    };
    let found = if answered {
      self.next_songs()
    } else {
      Vec::new()
    };
    // Neither a jam nor a blind test is lengthened.
    let taken = self.jam.is_some() || self.blind_active();
    match goal {
      // Else another track has its own flags.
      Goal::ListEnd(track) if track != self.player.track_gen => Vec::new(),
      Goal::ListEnd(_) if taken => {
        self.ui.autoplay_loading = false;
        self.ui.autoplay_waiting = false;
        Vec::new()
      }
      Goal::ListEnd(_) => self.after_list(found),
      // No radio any more: no request of its own will lower these.
      Goal::Refill(_) if !self.player.radio => {
        self.ui.radio_loading = false;
        self.ui.radio_waiting = false;
        Vec::new()
      }
      // And so has another radio.
      Goal::Refill(radio) if radio != self.player.radio_gen => Vec::new(),
      Goal::Refill(_) if taken => {
        self.ui.radio_loading = false;
        self.ui.radio_waiting = false;
        Vec::new()
      }
      Goal::Refill(_) => self.refill(found),
      Goal::Renew(queue) if taken || queue != self.player.queue_gen => {
        self.ui.next.renewing = None;
        Vec::new()
      }
      Goal::Renew(_) => self.renewal_rescue(found),
    }
  }

  /// The last answer of the engine, without what joined the queue since it was asked for.
  fn next_songs(&self) -> Vec<Track> {
    let platform = &self.data.platform;
    let tail = self.player.queue.len().saturating_sub(HIDDEN);
    let queued: HashSet<String> = self.player.queue[tail..]
      .iter()
      .map(|track| track.canonical_id(platform))
      .collect();
    self
      .taste_list(NEXT)
      .iter()
      .filter(|one| !queued.contains(&one.track.canonical_id(platform)))
      .map(|one| one.track.clone())
      .collect()
  }

  fn after_list(&mut self, found: Vec<Track>) -> Vec<Effect> {
    if found.len() >= ENOUGH {
      self.autoplay_take(found.into())
    } else {
      self.list_end_rescue(found)
    }
  }

  /// The current song, if YouTube is streaming it: only then may its radio be asked for.
  fn streamed_by_youtube(&self) -> Option<Track> {
    let platform = &self.data.platform;
    let current = self.player.current.as_ref();
    current
      .filter(|_| !self.ui.home.offline)
      .filter(|track| track.canonical_id(platform).starts_with("ytmusic:"))
      .filter(|track| !track.is_cached && !self.offline_has(track))
      .cloned()
  }

  /// The engine has too little: the radio of the current song, else `spare`, else the queue goes on as without
  /// autoplay.
  pub(crate) fn list_end_rescue(&mut self, spare: Vec<Track>) -> Vec<Effect> {
    let Some(seed) = self.streamed_by_youtube() else {
      return self.autoplay_take(spare.into());
    };
    self.ui.next.spare = spare;
    let avoid = self.data.wave_avoid(self.clock.ms());
    let body = self.radio_body(&seed, None, &avoid);
    vec![Effect::PrepareAutoplay {
      seed: Box::new(seed),
      body,
    }]
  }

  /// Songs of the engine for the "For you" radio, or none.
  pub(crate) fn refill(&mut self, found: Vec<Track>) -> Vec<Effect> {
    let radio = self.player.radio_gen;
    let left = self.ui.next.left.take().filter(|left| left.radio == radio);
    if !found.is_empty() {
      self.ui.radio_loading = false;
      self.player.append_page(found);
      return self.radio_go_on(true);
    }
    // No other world to go to: the queue of before.
    if let Some(left) = left.filter(|left| !left.removed.is_empty()) {
      self.ui.radio_loading = false;
      self.player.put_back(left.removed);
      return self.radio_go_on(true);
    }
    let Some(seed) = self.streamed_by_youtube() else {
      self.ui.radio_loading = false;
      return self.radio_go_on(false);
    };
    // No seed is kept: the engine is asked again next time.
    let avoid = self.data.wave_avoid(self.clock.ms());
    let body = self.radio_body(&seed, None, &avoid);
    let tag = ReplyTag::RadioRefill(radio);
    vec![post_json(tag, "/api/radio", &body)]
  }

  /// Playback that waited for the radio moves on, `added` or not.
  pub(crate) fn radio_go_on(&mut self, added: bool) -> Vec<Effect> {
    if !self.ui.radio_waiting {
      return Vec::new();
    }
    self.ui.radio_waiting = false;
    let data = &self.data;
    let in_jam = self.jam.is_some();
    let mut effects = Vec::new();
    let step = if added {
      self
        .player
        .play_after_refill(&|track| !in_jam && data.is_blocked(track))
    } else if self.player.radio_seed.is_some() {
      // Nothing to add to the radio of a track: it ends with the queue instead of looping on it.
      effects.push(toast_effect("Radio unavailable"));
      self.player.stop_radio();
      crate::player::NextStep::Nothing
    } else {
      self
        .player
        .advance(&|track| !in_jam && data.is_blocked(track))
    };
    effects.extend(self.apply_next(step, None));
    effects
  }

  /// What "Refresh" of "Next up" can change. The queue of a jam is everybody's, that of a blind test is hidden.
  pub(crate) fn renewal(&self) -> Option<Renewal> {
    if self.jam.is_some() || self.blind_active() {
      return None;
    }
    self.player.renewal()
  }

  /// "Refresh" waits for its songs: until they are there, the queue stays as it is and nothing else lengthens it.
  pub(crate) fn renewing(&self) -> bool {
    self.ui.next.renewing == Some(self.player.queue_gen)
  }

  /// "Refresh" of "Next up".
  pub(crate) fn renew_queue(&mut self) -> Vec<Effect> {
    if self.renewing() {
      return Vec::new();
    }
    match self.renewal() {
      None => Vec::new(),
      Some(Renewal::Draw) => {
        self.ui.mix.settle();
        let saved = self.player.draw_again();
        self.offer_undo(
          Undo::Queue(Box::new(saved)),
          &self.i18n.t("Queue refreshed"),
        )
      }
      Some(Renewal::Songs) => {
        // A page on its way would follow songs that are leaving.
        self.player.radio_gen = self.player.radio_gen.wrapping_add(1);
        self.ui.radio_loading = false;
        self.ui.autoplay_loading = false;
        let queue = self.player.queue_gen;
        self.ui.next.renewing = Some(queue);
        if let Some(seed) = &self.player.radio_seed {
          let page = self.player.radio_continuation.as_deref();
          return vec![self.renewal_radio(seed, page)];
        }
        if self.ask_next(Goal::Renew(queue)) {
          return Vec::new();
        }
        self.renewal_rescue(Vec::new())
      }
    }
  }

  fn renewal_radio(&self, seed: &Track, continuation: Option<&str>) -> Effect {
    let avoid = self.data.wave_avoid(self.clock.ms());
    let body = self.radio_body(seed, continuation, &avoid);
    let tag = ReplyTag::Renewal(self.player.queue_gen);
    post_json(tag, "/api/radio", &body)
  }

  /// The songs of the engine if they are enough, else the radio of the current song, else those few.
  fn renewal_rescue(&mut self, found: Vec<Track>) -> Vec<Effect> {
    if found.len() >= ENOUGH {
      return self.renewed(found);
    }
    let Some(seed) = self.streamed_by_youtube() else {
      return self.renewed(found);
    };
    self.ui.next.spare = found;
    vec![self.renewal_radio(&seed, None)]
  }

  /// The radio asked by "Refresh" has answered for the queue of generation `queue`.
  pub(crate) fn renewal_reply(&mut self, result: Result<Value, String>, queue: u64) -> Vec<Effect> {
    if queue != self.player.queue_gen || !self.renewing() {
      return Vec::new();
    }
    if self.jam.is_some() || self.blind_active() {
      self.ui.next.renewing = None;
      return Vec::new();
    }
    let page = self.radio_page(result);
    let spare = self.ui.next.take_spare();
    self.renewed(if page.is_empty() { spare } else { page })
  }

  /// Other songs than those that waited, or none: then the queue stays as it is.
  fn renewed(&mut self, mut found: Vec<Track>) -> Vec<Effect> {
    self.ui.next.renewing = None;
    found.retain(|track| !self.data.is_blocked(track));
    let mut effects = if found.is_empty() {
      vec![toast_effect(
        "No other songs found, the queue stays as it is",
      )]
    } else {
      self.ui.next.left = None;
      let saved = self.player.renew(found);
      self.offer_undo(
        Undo::Queue(Box::new(saved)),
        &self.i18n.t("Queue refreshed"),
      )
    };
    effects.extend(self.after_renewal());
    effects
  }

  /// The queue ended while "Refresh" waited: playback goes on with what came, or asks as it would have.
  fn after_renewal(&mut self) -> Vec<Effect> {
    let more = !self.player.up_next().is_empty();
    if self.ui.radio_waiting {
      return if more {
        self.radio_go_on(true)
      } else {
        self.request_radio_refill()
      };
    }
    if !self.ui.autoplay_waiting {
      return Vec::new();
    }
    if !more {
      return self.prepare_autoplay();
    }
    self.ui.autoplay_waiting = false;
    let data = &self.data;
    let step = self.player.advance(&|track| data.is_blocked(track));
    self.apply_next(step, None)
  }

  /// `track` was skipped. The third song of Riff in a row: what Riff had put after it makes way for another world.
  pub(crate) fn riff_skipped(&mut self, track: &Track) {
    let asked = self.player.asked;
    let of_riff = |origin| matches!(origin, Origin::Autoplay | Origin::ForYou);
    if asked.picked || !of_riff(asked.origin) || self.player.radio_seed.is_some() {
      return;
    }
    let id = song_id(track, &self.data.platform);
    self.ui.next.skips.push(id);
    if self.ui.next.skips.len() < SKIPS {
      return;
    }
    let songs = std::mem::take(&mut self.ui.next.skips);
    // A plugin that picks keeps the hand, and without recommendations nothing else would come.
    let kept = self.plugins.picks && self.player.shuffle_applies();
    if !self.player.radio || !self.settings.home_wave || kept {
      return;
    }
    let removed = self.player.take_upcoming(of_riff);
    // A page on its way is of the world being left.
    self.player.radio_gen = self.player.radio_gen.wrapping_add(1);
    self.ui.radio_loading = false;
    self.ui.next.left = Some(Left {
      radio: self.player.radio_gen,
      songs,
      removed,
    });
  }
}

/// The worlds and the artists a list does without.
#[derive(Default)]
struct Without {
  worlds: BTreeSet<WorldId>,
  artists: BTreeSet<u32>,
}

/// Known and new songs for `places` places, without the worlds nor the artists of the songs of `leave` if something
/// else remains.
pub(crate) fn both(engine: &Engine, now: &Now, places: usize, leave: &[SongId]) -> Vec<Pick> {
  if !leave.is_empty() {
    let without = Without {
      // The sundry world is no genre: only the artists skipped there are left.
      worlds: leave
        .iter()
        .map(|song| engine.world_of(song))
        .filter(|&world| world != WorldId(0))
        .collect(),
      artists: leave
        .iter()
        .filter_map(|song| engine.artist_of(song))
        .collect(),
    };
    // Three times as many asked, so that enough stays.
    let list = mixed(engine, now, places, places.saturating_mul(3), &without);
    if !list.is_empty() {
      return list;
    }
  }
  mixed(engine, now, places, places, &Without::default())
}

/// The share of new songs of the listener, one side making up for what the other misses.
fn mixed(engine: &Engine, now: &Now, places: usize, asked: usize, without: &Without) -> Vec<Pick> {
  let stays = |pick: &Pick| {
    let artist = engine.artist_of(&pick.song);
    !without.worlds.contains(&pick.world)
      && artist.is_none_or(|artist| !without.artists.contains(&artist))
  };
  let mut known = engine.known(now, asked);
  known.retain(stays);
  known.truncate(places);
  let share = (places as f64 * engine.fresh_share(now)).round() as usize;
  let wanted = share.max(places.saturating_sub(known.len())).min(places);
  let mut fresh = engine.fresh(now, wanted * (asked / places.max(1)));
  fresh.retain(|one| stays(one) && known.iter().all(|held| held.song != one.song));
  fresh.truncate(wanted);
  known.truncate(places.saturating_sub(fresh.len()));
  spread(known, fresh)
}

/// The page of YouTube with the artists heard lately moved up: `√(1 + a30) / (rank + 8)`, `a30` the listens of the
/// artist, halved every thirty days.
pub(crate) fn rank_page(page: Vec<Track>, log: &ListenLog, now_ms: i64) -> Vec<Track> {
  let names = |artist: &str| -> Vec<String> {
    let names = split_artists(artist).into_iter();
    names.map(|name| name.to_lowercase()).collect()
  };
  let by: Vec<Vec<String>> = page
    .iter()
    .map(|track| names(track.artist.as_deref().unwrap_or("")))
    .collect();
  // By the text that names them first: each is then split once.
  let mut credits: HashMap<&str, f64> = HashMap::new();
  for listen in log.listens() {
    let days = now_ms.saturating_sub(listen.start.ms) as f64 / 86_400_000.0;
    if days <= LOOKED_BACK_DAYS
      && listen.heard.is_none_or(|seconds| seconds >= HEARD)
      && let Some(info) = log.song(&listen.song)
    {
      *credits.entry(&info.artist).or_default() += 0.5_f64.powf(days.max(0.0) / HALF_LIFE_DAYS);
    }
  }
  let mut artists: HashMap<&str, f64> = by
    .iter()
    .flatten()
    .map(|name| (name.as_str(), 0.0))
    .collect();
  for (credit, weight) in credits {
    // Splitting costs far more than looking: only the credits that may name an artist of the page.
    let lower = credit.to_lowercase();
    if !artists.keys().any(|name| lower.contains(name)) {
      continue;
    }
    for name in names(credit) {
      if let Some(heard) = artists.get_mut(name.as_str()) {
        *heard += weight;
      }
    }
  }
  let mut ranked: Vec<(f64, Track)> = page
    .into_iter()
    .zip(&by)
    .enumerate()
    .map(|(rank, (track, names))| {
      let heard = names
        .iter()
        .filter_map(|name| artists.get(name.as_str()).copied())
        .fold(0.0, f64::max);
      let score = (1.0 + heard).sqrt() / (rank as f64 + DAMPING);
      (score, track)
    })
    .collect();
  ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
  ranked.into_iter().map(|(_, track)| track).collect()
}

#[cfg(test)]
#[path = "what_follows_tests.rs"]
mod tests;
