//! What a choice teaches: the song asked for against others that could have been, and the weights that follow.

use crate::card::NONE;
use crate::engine::{Engine, HEARD_AHEAD};
use crate::facts::{Now, Usage};
use crate::listen::{DeviceId, Listen, Moment, Origin};
use crate::score::{SIGNALS, Signal};
use crate::song::SongId;
use crate::state::{SESSION_GAP, State, last_sound};
use std::collections::{BTreeSet, BinaryHeap};

/// Songs drawn against a choice, those of them kept for their note, and as many of the others.
const DRAWN: usize = 40;
const BEST: usize = 8;
/// Below this many rivals, nothing is learned.
const NEEDED: usize = 16;
/// Seconds under which a song replaced was a slip.
const SLIP: u32 = 10;
/// Songs kept of a session that never ends.
const SESSION_SONGS: usize = 500;

/// How fast a model moves: what it keeps of its spread at each choice, and the spread it comes back to.
#[derive(Clone, Copy)]
pub(crate) struct Pace {
  pub name: &'static str,
  keep: f64,
  pub base: f64,
}

/// The first one serves when both do as well.
pub(crate) const PACES: [Pace; 2] = [
  Pace {
    name: "steady",
    keep: 0.998,
    base: 12.0,
  },
  Pace {
    name: "quick",
    keep: 0.98,
    base: 4.0,
  },
];

/// The signals of a song, and how many songs it stands for.
pub(crate) type Rival = ([f64; SIGNALS], f64);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Model {
  pub weights: [f64; SIGNALS],
  /// The larger, the less a choice moves the weight.
  pub spread: [f64; SIGNALS],
  /// Its recent mistakes: the logarithm of the chance it gave to each choice, fading.
  pub loss: f64,
}

impl Model {
  pub const fn new(weights: [f64; SIGNALS], pace: &Pace) -> Self {
    Self {
      weights,
      spread: [pace.base; SIGNALS],
      loss: 0.0,
    }
  }

  pub fn score(&self, signals: &[f64; SIGNALS]) -> f64 {
    self.weights.iter().zip(signals).map(|(w, x)| w * x).sum()
  }

  /// One step towards what would have foretold the choice.
  pub fn learn(&mut self, pace: &Pace, chosen: &[f64; SIGNALS], rivals: &[Rival]) {
    let all = || std::iter::once((chosen, 1.0)).chain(rivals.iter().map(|(x, many)| (x, *many)));
    let scores: Vec<f64> = all().map(|(x, many)| self.score(x) + many.ln()).collect();
    let top = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut chances: Vec<f64> = scores.iter().map(|s| (s - top).exp()).collect();
    let sum: f64 = chances.iter().sum();
    if !sum.is_finite() || sum <= 0.0 {
      return;
    }
    chances.iter_mut().for_each(|p| *p /= sum);
    let own = chances.first().copied().unwrap_or(0.0).max(1e-9);
    self.loss = 0.98 * self.loss - own.ln();
    for (i, (weight, spread)) in self.weights.iter_mut().zip(&mut self.spread).enumerate() {
      let at = || all().map(|(x, _)| x[i]).zip(&chances);
      let mean: f64 = at().map(|(x, p)| p * x).sum();
      let variance: f64 = at().map(|(x, p)| p * (x - mean).powi(2)).sum();
      *spread = pace.keep * *spread + (1.0 - pace.keep) * pace.base + variance;
      *weight = (*weight + (chosen[i] - mean) / *spread).clamp(-5.0, 5.0);
    }
  }
}

/// The songs a device played without half an hour of silence, up to now.
struct Session {
  device: DeviceId,
  start: i64,
  end: i64,
  songs: Vec<SongId>,
}

/// The last session of each device.
#[derive(Default)]
pub(crate) struct Sessions(Vec<Session>);

impl Sessions {
  /// What the session a listen at `ms` belongs to has played before it.
  pub fn open(&self, device: DeviceId, ms: i64) -> &[SongId] {
    self
      .0
      .iter()
      .find(|s| s.device == device && s.start <= ms && ms <= s.end.saturating_add(SESSION_GAP))
      .map_or(&[], |s| &s.songs)
  }

  pub fn hear(&mut self, listen: &Listen) {
    // A guessed date makes no session.
    if listen.estimated {
      return;
    }
    let (start, end) = (listen.start.ms, last_sound(listen, None));
    let Some(session) = self.0.iter_mut().find(|s| s.device == listen.device.id) else {
      self.0.push(Session {
        device: listen.device.id,
        start,
        end,
        songs: vec![listen.song.clone()],
      });
      return;
    };
    // Told late, from before this session.
    if end.saturating_add(SESSION_GAP) < session.start {
      return;
    }
    if start > session.end.saturating_add(SESSION_GAP) {
      session.songs.clear();
      (session.start, session.end) = (start, end);
    }
    session.start = session.start.min(start);
    session.end = session.end.max(end);
    if session.songs.len() == SESSION_SONGS {
      session.songs.remove(0);
    }
    session.songs.push(listen.song.clone());
  }
}

/// Spreads the bits of a number over all of them.
const fn mix(n: u64) -> u64 {
  let n = n.wrapping_add(0x9E37_79B9_7F4A_7C15);
  let n = (n ^ n >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
  let n = (n ^ n >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
  n ^ n >> 31
}

/// A number that depends on the id alone: a draw is the same whatever the order of the table.
fn key_of(id: &SongId) -> u64 {
  id.as_str().bytes().fold(0xCBF2_9CE4_8422_2325, |key, b| {
    (key ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
  })
}

/// Whether a listen teaches: this very song asked for, by someone who heard it. What a row of Riff held is not in
/// the log: without `shown`, a choice made there would only teach that what Riff shows is liked.
pub(crate) fn teaches(listen: &Listen, shown: &[SongId]) -> bool {
  let from_riff = matches!(
    listen.origin,
    Origin::Now | Origin::ForYou | Origin::Mix | Origin::Radio | Origin::Autoplay
  );
  listen.picked
    && !listen.estimated
    && !listen.muted
    && listen.heard.is_none_or(|seconds| seconds >= SLIP)
    && listen.origin != Origin::Jam
    && !(from_riff && shown.is_empty())
}

impl Engine {
  /// What the listener chose, `shown` being the row it was chosen in, empty outside a row. To tell before the
  /// listen itself, which would make the song a known one.
  pub fn learn(&mut self, chosen: &SongId, shown: &[SongId], now: &Now) {
    self.teach(chosen, shown, now, true);
  }

  /// A closed listen, about to be [heard](Engine::hear): teaches if this song was asked for by hand, against the
  /// session it falls in. `shown`: the other songs of the row it was chosen in. Whether anything was learned.
  pub fn lesson(&mut self, listen: &Listen, shown: &[SongId]) -> bool {
    let start = listen.start;
    if !teaches(listen, shown)
      || start.ms.saturating_sub(self.config.origin) > HEARD_AHEAD
      || self.has_heard(listen)
    {
      return false;
    }
    let session = self.sessions.open(listen.device.id, start.ms).to_vec();
    let now = Now {
      at: start,
      session: &session,
      usage: if session.is_empty() {
        Usage::Home
      } else {
        Usage::Next
      },
      playable: None,
      hidden: &[],
      hidden_new: &[],
      refreshes: 0,
      discover: false,
    };
    let here = listen.device.id == self.config.here;
    self.teach(&listen.song, shown, &now, here)
  }

  /// The songs of the session under way on this device, the last one heard at the end; empty after half an hour of
  /// silence.
  #[must_use]
  pub fn session(&self, at: Moment) -> &[SongId] {
    self.sessions.open(self.config.here, at.ms)
  }

  fn has_heard(&self, listen: &Listen) -> bool {
    self.table.find(&listen.song).is_some_and(|song| {
      let state = &self.state;
      state.knows(&self.table, song, listen.device.id, listen.start.ms)
    })
  }

  fn teach(&mut self, chosen: &SongId, shown: &[SongId], now: &Now, here: bool) -> bool {
    let new = self.table.songs.iter().skip(self.keys.len());
    self.keys.extend(new.map(|song| key_of(&song.id)));
    let Some((own, rivals)) = self.compared(chosen, shown, now, here) else {
      return false;
    };
    self.weights.learn(now.usage, &own, &rivals);
    self.weights.learned = now.at.ms;
    true
  }

  /// The signals of the chosen song and those of its rivals. `None`: nothing to learn from.
  fn compared(
    &self,
    chosen: &SongId,
    shown: &[SongId],
    now: &Now,
    here: bool,
  ) -> Option<([f64; SIGNALS], Vec<Rival>)> {
    let chosen = self.table.group_of(chosen)?;
    let view = self.view(now.at);
    let known = |group: u32| {
      let of = self.table.groups.get(group as usize);
      let card = view.cards.get(group as usize);
      of.is_some_and(|g| {
        !g.members.is_empty() && (g.liked.is_some() || card.is_some_and(|c| c.any))
      })
    };
    if !known(chosen) {
      return None;
    }
    let played: BTreeSet<u32> = now
      .session
      .iter()
      .filter_map(|id| self.table.group_of(id))
      .collect();
    let refused = |group: u32| {
      let of = self.table.groups.get(group as usize);
      of.is_none_or(|g| g.refused)
    };
    let rival = |group: u32| group != chosen && !refused(group) && !played.contains(&group);
    let seed = mix(now.at.ms as u64);
    let (drawn, count) = if shown.is_empty() {
      self.draw(&view, seed, rival)
    } else {
      let row: BTreeSet<u32> = shown
        .iter()
        .filter_map(|id| self.table.group_of(id))
        .filter(|&group| rival(group) && known(group))
        .collect();
      let row: Vec<(u64, u32)> = row.into_iter().map(|g| (self.key(g, seed), g)).collect();
      let count = row.len();
      (row, count)
    };
    if drawn.len() < NEEDED {
      return None;
    }
    let asked = self.asked(&view, now);
    let signals = |group: u32| {
      let mut x = self.signals(&view, &asked, group)?;
      if !here {
        // These three speak of this device, and the choice was made on another.
        for signal in [Signal::Device, Signal::Skipped, Signal::WorldDevice] {
          x[signal as usize] = 0.0;
        }
      }
      x.iter().all(|v| v.is_finite()).then_some(x)
    };
    let own = signals(chosen)?;
    let mut noted: Vec<(f64, u64, [f64; SIGNALS])> = drawn
      .iter()
      .filter_map(|&(key, group)| {
        let x = signals(group)?;
        Some((self.weights.score(&x, now.usage), key, x))
      })
      .collect();
    noted.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    if !shown.is_empty() {
      return Some((own, noted.into_iter().map(|n| (n.2, 1.0)).collect()));
    }
    // The best ones, each for the songs left out of the draw, and as many of the others spread over their notes.
    let each = count as f64 / noted.len().max(1) as f64;
    let others = noted.split_off(noted.len().min(BEST));
    let few = others.len().min(BEST);
    let for_each = each * others.len() as f64 / few.max(1) as f64;
    let mut rivals: Vec<Rival> = noted.into_iter().map(|n| (n.2, each)).collect();
    rivals.extend(
      (0..few)
        .filter_map(|i| others.get(i * others.len() / few))
        .map(|n| (n.2, for_each)),
    );
    Some((own, rivals))
  }

  fn key(&self, group: u32, seed: u64) -> u64 {
    // Members are sorted by id: the first one names the group in every engine.
    let first = self.table.groups.get(group as usize);
    let first = first.and_then(|g| g.members.first()).copied();
    let key = self.keys.get(first.unwrap_or(NONE) as usize);
    mix(key.copied().unwrap_or(0) ^ seed)
  }

  /// Known songs drawn at random, and how many there were to draw from.
  fn draw(&self, view: &State, seed: u64, rival: impl Fn(u32) -> bool) -> (Vec<(u64, u32)>, usize) {
    let mut drawn: BinaryHeap<(u64, u32)> = BinaryHeap::with_capacity(DRAWN + 1);
    let mut count = 0;
    let cards = view.cards.iter_from(0).zip(&self.table.groups);
    for (group, (card, of)) in (0..).zip(cards) {
      if of.members.is_empty() || !card.any && of.liked.is_none() || !rival(group) {
        continue;
      }
      count += 1;
      let one = (self.key(group, seed), group);
      if drawn.len() < DRAWN {
        drawn.push(one);
      } else if let Some(mut last) = drawn.peek_mut()
        && one < *last
      {
        *last = one;
      }
    }
    (drawn.into_vec(), count)
  }
}
