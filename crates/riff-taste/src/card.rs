//! What is remembered of each song, of each artist and of all the listens together. Sums that fade are kept
//! "forward", as `v·2^(t/half)`: one factor brings them all back to the moment of a question.

use crate::listen::DeviceId;
use std::sync::Arc;

/// Half-lives in hours.
pub(crate) const HALF: [f64; 3] = [72.0, 720.0, 4320.0];
const HABIT_HALF: f64 = 2160.0;
const USUAL_HALF: f64 = 1440.0;
/// A listen worth less changes no date and no rhythm.
pub(crate) const COUNTS: f32 = 0.25;
pub(crate) const NONE: u32 = u32::MAX;

pub(crate) mod flag {
  /// Its hour and its day of the week are sure.
  pub const HOURLY: u16 = 1;
  /// The kind of its device is told.
  pub const KNOWN_KIND: u16 = 2;
  pub const HERE: u16 = 4;
  pub const REST: u16 = 8;
  /// Riff chose it.
  pub const CHAINED: u16 = 16;
  /// The listener chose the list it came from.
  pub const OWN: u16 = 32;
  /// First line of its song.
  pub const NEW: u16 = 64;
  /// Joined to the listen it takes up again.
  pub const ABSORBED: u16 = 128;
  /// A share of a total.
  pub const SUMMED: u16 = 256;
}

/// A line of the log, once its worth is settled.
#[derive(Clone)]
pub(crate) struct Entry {
  pub ms: i64,
  /// Hours since the origin of the engine.
  pub t: f64,
  pub day: i64,
  pub song: u32,
  pub device: DeviceId,
  /// The line before this one for the same song.
  pub prev: u32,
  pub session: u32,
  pub value: f32,
  pub skip: f32,
  pub hour: u8,
  pub flags: u16,
}

impl Entry {
  pub const fn is(&self, flag: u16) -> bool {
    self.flags & flag != 0
  }
}

/// A list in blocks that are shared until written: a copy of the whole state costs a few pointers.
#[derive(Clone)]
pub(crate) struct Chunked<T>(Vec<Arc<Vec<T>>>);

const CHUNK: usize = 256;

impl<T> Default for Chunked<T> {
  fn default() -> Self {
    Self(Vec::new())
  }
}

impl<T: Clone> Chunked<T> {
  pub fn len(&self) -> usize {
    self
      .0
      .last()
      .map_or(0, |last| (self.0.len() - 1) * CHUNK + last.len())
  }

  pub fn push(&mut self, item: T) {
    match self.0.last_mut() {
      Some(last) if last.len() < CHUNK => Arc::make_mut(last).push(item),
      _ => {
        let mut block = Vec::with_capacity(CHUNK);
        block.push(item);
        self.0.push(Arc::new(block));
      }
    }
  }

  pub fn get(&self, index: usize) -> Option<&T> {
    self.0.get(index / CHUNK)?.get(index % CHUNK)
  }

  pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
    Arc::make_mut(self.0.get_mut(index / CHUNK)?).get_mut(index % CHUNK)
  }

  pub fn iter_from(&self, index: usize) -> impl Iterator<Item = &T> {
    let first = self.0.get(index / CHUNK..).unwrap_or_default();
    first
      .iter()
      .flat_map(|block| block.iter())
      .skip(index % CHUNK)
  }
}

#[derive(Clone, Copy, Default)]
struct Recent {
  weight: f32,
  hour: u8,
  flags: u16,
}

/// The habits a song can have: an hour, a kind of day, a device.
#[derive(Clone, Copy)]
pub(crate) enum Habit {
  Hour,
  Week,
  Device,
}

impl Habit {
  pub const ALL: [Self; 3] = [Self::Hour, Self::Week, Self::Device];

  /// The case of a listen, `None` when it says nothing of this habit.
  fn case(self, hour: u8, flags: u16) -> Option<u8> {
    let (sure, case) = match self {
      Self::Hour => (flag::HOURLY, hour),
      Self::Week => (flag::HOURLY, u8::from(flags & flag::REST != 0)),
      Self::Device => (flag::KNOWN_KIND, u8::from(flags & flag::HERE == 0)),
    };
    (flags & sure != 0).then_some(case)
  }
}

/// How far a song is above what is usual: `a` of its `n` recent listens fall there, against `usual` of all.
pub(crate) fn lift(a: f64, n: f64, usual: f64) -> f64 {
  ((a + 3.0 * usual) / ((n + 3.0) * usual)).ln()
}

#[derive(Clone)]
pub(crate) struct Card {
  past: [f64; 3],
  today: [f64; 3],
  pub day: i64,
  /// Days heard among the sixteen up to `day`.
  pub seen: u16,
  pub last: f64,
  /// Moving average of the logarithm of the hours between two listens.
  pub gap_ln: f64,
  /// Listens worth a quarter or more.
  pub listens: u32,
  /// Heard at all.
  pub any: bool,
  /// Has a line in the log.
  pub played: bool,
  /// Skips of this device.
  pub skips: f64,
  recent: [Recent; 16],
  length: u8,
  recent_at: f64,
  /// How sure each habit is, 0 to 1.
  pub habit: [f32; 3],
  pub last_entry: u32,
}

impl Default for Card {
  fn default() -> Self {
    Self {
      past: [0.0; 3],
      today: [0.0; 3],
      day: i64::MIN,
      seen: 0,
      last: f64::NEG_INFINITY,
      gap_ln: 72_f64.ln(),
      listens: 0,
      any: false,
      played: false,
      skips: 0.0,
      recent: [Recent::default(); 16],
      length: 0,
      recent_at: 0.0,
      habit: [0.0; 3],
      last_entry: NONE,
    }
  }
}

impl Card {
  /// The sum of one half-life, brought back by its factor.
  pub fn plays(&self, half: usize, decay: f64) -> f64 {
    (self.past[half] + self.today[half]) * decay
  }

  pub fn hear(&mut self, entry: &Entry, common: &Common) {
    let value = f64::from(entry.value);
    let counts = entry.value >= COUNTS;
    let same_day = entry.day <= self.day;
    for (i, half) in HALF.iter().enumerate() {
      let x = value * (entry.t / half).exp2();
      if !counts {
        self.past[i] += x;
      } else if same_day {
        // Each listen of a day counts for seven tenths of the one after it.
        self.today[i] = x + 0.7 * self.today[i];
      } else {
        self.past[i] += self.today[i];
        self.today[i] = x;
      }
    }
    if counts {
      let days = entry.day.saturating_sub(self.day);
      if !same_day {
        self.seen = if self.listens == 0 || days >= 16 {
          0
        } else {
          self.seen << days
        };
        self.day = entry.day;
      }
      self.seen |= 1;
      if self.listens > 0 && entry.t >= self.last {
        let gap = (entry.t - self.last).max(0.2);
        self.gap_ln = 0.85 * self.gap_ln + 0.15 * gap.ln();
      }
      self.last = self.last.max(entry.t);
      self.listens = self.listens.saturating_add(1);
    }
    self.any = true;
    let fade = if self.length == 0 {
      0.0
    } else {
      0.9 * (-(entry.t - self.recent_at).max(0.0) / HABIT_HALF).exp2()
    };
    self.recent.rotate_right(1);
    for older in &mut self.recent[1..] {
      older.weight *= fade as f32;
    }
    self.recent[0] = Recent {
      weight: entry.value,
      hour: entry.hour,
      flags: entry.flags,
    };
    self.recent_at = if self.length == 0 {
      entry.t
    } else {
      self.recent_at.max(entry.t)
    };
    self.length = (self.length + 1).min(16);
    self.habit = Habit::ALL.map(|habit| self.proof(habit, entry.t, common));
  }

  fn recent(&self) -> &[Recent] {
    &self.recent[..usize::from(self.length)]
  }

  /// Each listen is judged by the formula without itself: a habit is one when they foretell each other.
  fn proof(&self, habit: Habit, t: f64, common: &Common) -> f32 {
    let mut cases = [(0.0, 0); 16];
    let mut count = 0;
    for r in self.recent() {
      if let Some(case) = habit.case(r.hour, r.flags) {
        cases[count] = (f64::from(r.weight), case);
        count += 1;
      }
    }
    if count < 3 {
      return 0.0;
    }
    let cases = &cases[..count];
    let total: f64 = cases.iter().map(|c| c.0).sum();
    let mut usual = [None; 24];
    let mut proof = 0.0;
    for (i, &(weight, case)) in cases.iter().enumerate() {
      let near: f64 = cases
        .iter()
        .enumerate()
        .filter(|&(j, _)| j != i)
        .map(|(_, &(other, at))| other * common.near(habit, at, case))
        .sum();
      let usual = *usual[usize::from(case)].get_or_insert_with(|| common.usual(habit, case, t));
      proof += weight * lift(near, total - weight, usual);
    }
    ((proof - 0.5) / 2.0).clamp(0.0, 1.0) as f32
  }

  /// The hour of the clock the recent listens gather around.
  pub fn usual_hour(&self, common: &Common) -> Option<u8> {
    let gathered = |case: u8| {
      let listens = self.recent().iter().filter_map(|r| {
        let at = Habit::Hour.case(r.hour, r.flags)?;
        Some(f64::from(r.weight) * common.near(Habit::Hour, at, case))
      });
      listens.sum::<f64>()
    };
    let hours = (0..24).map(|hour| (gathered(hour), hour));
    let best = hours.max_by(|a, b| a.0.total_cmp(&b.0))?;
    (best.0 > 0.0).then_some(best.1)
  }

  /// Recent listens that fall where the question is, and all of them, faded to `t`.
  pub fn around(&self, habit: Habit, case: u8, t: f64, common: &Common) -> (f64, f64) {
    let fade = (-(t - self.recent_at).max(0.0) / HABIT_HALF).exp2();
    let (mut near, mut all) = (0.0, 0.0);
    for r in self.recent() {
      if let Some(at) = habit.case(r.hour, r.flags) {
        near += f64::from(r.weight) * common.near(habit, at, case);
        all += f64::from(r.weight);
      }
    }
    (near * fade, all * fade)
  }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Artist {
  pub burst: f64,
  pub month: f64,
  pub heard: bool,
}

impl Artist {
  pub fn add(&mut self, entry: &Entry) {
    if entry.value > 0.0 {
      let value = f64::from(entry.value);
      self.burst += value * (entry.t / HALF[0]).exp2();
      self.month += value * (entry.t / HALF[1]).exp2();
      self.heard = true;
    }
  }
}

/// The listens of all songs.
#[derive(Clone)]
pub(crate) struct Common {
  hours: [f64; 24],
  rest: [f64; 2],
  device: [f64; 2],
  /// Gaussian of 1.5 h around the clock, by distance, summing to 1.
  kernel: [f64; 24],
  pub month: f64,
  /// Day of the latest listen.
  pub day: i64,
  pub listens: u32,
  pub heard: u32,
  /// Pairs of one artist among the songs that follow each other in the listener's own lists.
  pub pairs: u32,
  pub same_artist: u32,
  /// Session and artist of the last listen of each session still open.
  last: Vec<(u32, u32)>,
}

impl Default for Common {
  fn default() -> Self {
    let bell = |d: usize| (-0.5 * (d.min(24 - d) as f64 / 1.5).powi(2)).exp();
    let area: f64 = (0..24).map(bell).sum();
    Self {
      hours: [0.0; 24],
      rest: [0.0; 2],
      device: [0.0; 2],
      kernel: std::array::from_fn(|d| bell(d) / area),
      month: 0.0,
      day: i64::MIN,
      listens: 0,
      heard: 0,
      pairs: 0,
      same_artist: 0,
      last: Vec::new(),
    }
  }
}

impl Common {
  fn near(&self, habit: Habit, at: u8, case: u8) -> f64 {
    match habit {
      Habit::Hour => self.kernel[usize::from((at + 24 - case) % 24)],
      _ => f64::from(u8::from(at == case)),
    }
  }

  /// The share of all listens that fall there, smoothed by twenty of an even listener.
  pub fn usual(&self, habit: Habit, case: u8, t: f64) -> f64 {
    let fade = (-t / USUAL_HALF).exp2();
    let case = usize::from(case);
    let (near, all, even) = match habit {
      Habit::Hour => (
        (0..24)
          .map(|i| self.hours[i] * self.kernel[(i + 24 - case) % 24])
          .sum(),
        self.hours.iter().sum::<f64>(),
        1.0 / 24.0,
      ),
      Habit::Week => (
        self.rest[case],
        self.rest.iter().sum(),
        [5.0, 2.0][case] / 7.0,
      ),
      // With one device there is nothing to tell apart.
      Habit::Device => (
        self.device[case],
        self.device.iter().sum(),
        match (self.device[1] > 0.0, case) {
          (true, _) => 0.5,
          (false, 0) => 1.0,
          (false, _) => 0.0,
        },
      ),
    };
    let usual = (near * fade + 20.0 * even) / (all * fade + 20.0);
    usual.max(f64::MIN_POSITIVE)
  }

  pub fn add(&mut self, entry: &Entry) {
    self.day = self.day.max(entry.day);
    let value = f64::from(entry.value);
    let weight = value * (entry.t / USUAL_HALF).exp2();
    if entry.is(flag::HOURLY) {
      self.hours[usize::from(entry.hour % 24)] += weight;
      self.rest[usize::from(entry.is(flag::REST))] += weight;
    }
    if entry.is(flag::KNOWN_KIND) {
      self.device[usize::from(!entry.is(flag::HERE))] += weight;
    }
    self.month += value * (entry.t / HALF[1]).exp2();
    if entry.value >= COUNTS {
      self.listens = self.listens.saturating_add(1);
    }
  }

  pub fn follow(&mut self, entry: &Entry, artist: u32) {
    if entry.is(flag::SUMMED) {
      return;
    }
    let before = self.last.iter_mut().find(|l| l.0 == entry.session);
    if let Some(before) = before {
      if entry.is(flag::OWN) && artist != NONE {
        self.pairs = self.pairs.saturating_add(1);
        self.same_artist = self
          .same_artist
          .saturating_add(u32::from(before.1 == artist));
      }
      before.1 = artist;
    } else {
      // Sessions of a few devices at most are open at once.
      if self.last.len() == 8 {
        self.last.remove(0);
      }
      self.last.push((entry.session, artist));
    }
  }
}
