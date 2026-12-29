//! From notes to a list: who may be proposed, the draw of the day, the caps and the order.

use crate::card::{Chunked, NONE, flag};
use crate::facts::{Now, Usage, WorldId};
use crate::listen::Moment;
use crate::same::{Group, Info, Table};
use crate::score::{At, Links};
use crate::state::State;
use crate::worlds::Worlds;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

const AGAIN_AFTER: i64 = 90 * 60_000;
/// Listens of the current song that tell what follows it, and lines read after each.
const LOOKED_BACK: usize = 50;
const LOOKED_AHEAD: usize = 100;

/// Christmas songs are proposed from 15 November to 6 January.
fn in_season(at: Moment) -> bool {
  // Civil date from the number of days since 1970, counting years from March.
  let days = at.day(0).rem_euclid(146_097) + 719_468;
  let of_era = days % 146_097;
  let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
  let of_year = of_era - (365 * year + year / 4 - year / 100);
  let march_month = (5 * of_year + 2) / 153;
  let day = of_year - (153 * march_month + 2) / 5 + 1;
  match (march_month + 2) % 12 + 1 {
    11 => day >= 15,
    12 => true,
    1 => day <= 6,
    _ => false,
  }
}

/// The one place that says a song is not to be proposed, for every list.
pub(crate) struct Gate<'a> {
  table: &'a Table,
  heard: &'a Chunked<i64>,
  now: &'a Now<'a>,
  /// Groups of the session and of the hidden songs.
  shut: BTreeSet<u32>,
  season: bool,
}

impl<'a> Gate<'a> {
  pub fn new(table: &'a Table, view: &'a State, now: &'a Now<'a>) -> Self {
    let shut = now
      .session
      .iter()
      .chain(now.hidden)
      .filter_map(|id| table.group_of(id))
      .collect();
    Self {
      table,
      heard: &view.heard,
      now,
      shut,
      season: in_season(now.at),
    }
  }

  /// The same gate for the songs never heard.
  pub fn of_new(mut self) -> Self {
    let hidden = self.now.hidden_new.iter();
    let hidden = hidden.filter_map(|id| self.table.group_of(id));
    self.shut.extend(hidden);
    self
  }

  /// Last sound of an entry of the table.
  fn last(&self, song: u32) -> i64 {
    self.heard.get(song as usize).copied().unwrap_or(i64::MIN)
  }

  /// One of its versions was heard, or skipped, a moment ago.
  pub fn just_heard(&self, of: &Group) -> bool {
    let recent = self.now.at.ms.saturating_sub(AGAIN_AFTER);
    of.members.iter().any(|&song| self.last(song) > recent)
  }

  /// The version of a group to propose among those that `fits`: the last heard that can be played.
  pub fn pass(&self, group: u32, fits: impl Fn(&Info) -> bool) -> Option<u32> {
    let of = self.table.groups.get(group as usize)?;
    let shut = of.refused || of.christmas && !self.season || self.shut.contains(&group);
    if shut || self.just_heard(of) {
      return None;
    }
    let mut best: Option<(i64, u32)> = None;
    for &song in &of.members {
      let heard = self.last(song);
      let Some(info) = self.table.songs.get(song as usize) else {
        continue;
      };
      let playable = self.now.playable.is_none_or(|p| p.contains(&info.id));
      // Members are sorted by id, which settles a tie.
      if info.titled && !info.gone && playable && fits(info) && best.is_none_or(|b| heard > b.0) {
        best = Some((heard, song));
      }
    }
    best.map(|b| b.1)
  }
}

#[derive(Clone, Copy)]
pub(crate) struct Ranked {
  pub score: f64,
  /// Settles equal scores: the rank among the likes of a song never heard.
  pub tie: u32,
  pub song: u32,
  pub group: u32,
  pub artist: u32,
}

/// Best first; the id settles what nothing else does.
pub(crate) fn order(table: &Table, a: &Ranked, b: &Ranked) -> std::cmp::Ordering {
  let id = |r: &Ranked| table.songs.get(r.song as usize).map(|s| &s.id);
  b.score
    .total_cmp(&a.score)
    .then(a.tie.cmp(&b.tie))
    .then_with(|| id(a).cmp(&id(b)))
}

pub(crate) struct Rng(u64);

impl Rng {
  /// The same draw all day long, until a refresh.
  pub fn new(now: &Now) -> Self {
    let usage = u64::from(now.usage == Usage::Next);
    let day = now.at.day(0) as u64;
    let seed = day.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (u64::from(now.refreshes) << 1 | usage);
    let mut rng = Self(seed.wrapping_mul(0xBF58_476D_1CE4_E5B9) | 1);
    for _ in 0..10 {
      rng.unit();
    }
    rng
  }

  /// Between 0 and 1, both excluded.
  pub fn unit(&mut self) -> f64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    ((self.0 >> 12) as f64 + 0.5) / (1_u64 << 52) as f64
  }
}

/// The best of `list`, moved around by a Gumbel noise: among three times the places of a row, or the sixty best
/// after a song. Known songs move less until a refresh asks for others: on real listeners, 0.35 costs 1.3 points
/// on the first song played, 0.2 half of it.
pub(crate) fn draw(
  table: &Table,
  mut list: Vec<Ranked>,
  places: usize,
  now: &Now,
  known: bool,
  rng: &mut Rng,
) -> Vec<Ranked> {
  let (size, heat) = match now.usage {
    Usage::Home if known && now.refreshes == 0 => (places.saturating_mul(3), 0.2),
    Usage::Home => (places.saturating_mul(3), 0.35),
    Usage::Next => (places.max(60), 0.7),
  };
  if size < list.len() {
    list.select_nth_unstable_by(size, |a, b| order(table, a, b));
    list.truncate(size);
  }
  list.sort_unstable_by(|a, b| order(table, a, b));
  for one in &mut list {
    one.score -= heat * (-rng.unit().ln()).ln();
  }
  list.sort_unstable_by(|a, b| order(table, a, b));
  list
}

/// What a list of `places` places holds at most of each artist and of each world.
pub(crate) struct Caps<'a> {
  pub view: &'a State,
  pub worlds: &'a Worlds,
  pub current: Option<u32>,
  pub places: usize,
  pub at: &'a At,
}

impl Caps<'_> {
  /// Three, or half as much again as the share of the artist in the last month.
  fn artist(&self, artist: u32) -> usize {
    if artist == NONE {
      return usize::MAX;
    }
    let month = self
      .view
      .artists
      .get(artist as usize)
      .map_or(0.0, |a| a.month);
    let share = if self.view.common.month > 0.0 {
      month / self.view.common.month
    } else {
      0.0
    };
    ((1.5 * share * self.places as f64).ceil() as usize).max(3)
  }
}

/// Places taken by each artist and each world.
#[derive(Default)]
pub(crate) struct Taken {
  artists: BTreeMap<u32, usize>,
  worlds: BTreeMap<WorldId, usize>,
}

impl Taken {
  pub fn artist_full(&self, caps: &Caps, one: &Ranked) -> bool {
    self.artists.get(&one.artist).copied().unwrap_or(0) >= caps.artist(one.artist)
  }

  pub fn world_full(&self, caps: &Caps, one: &Ranked) -> bool {
    let world = caps.worlds.of(one.group);
    let cap = caps.worlds.cap(world, caps.places, caps.current, caps.at);
    self.worlds.get(&world).copied().unwrap_or(0) >= cap
  }

  pub fn add(&mut self, caps: &Caps, one: &Ranked) {
    *self.artists.entry(one.artist).or_default() += 1;
    *self.worlds.entry(caps.worlds.of(one.group)).or_default() += 1;
  }

  /// [`Taken::add`] in `world`, unless that world is full.
  pub fn add_within(&mut self, caps: &Caps, one: &Ranked, world: WorldId) -> bool {
    let cap = caps.worlds.cap(world, caps.places, caps.current, caps.at);
    let held = self.worlds.entry(world).or_default();
    if *held >= cap {
      return false;
    }
    *held += 1;
    *self.artists.entry(one.artist).or_default() += 1;
    true
  }

  pub fn total(&self) -> usize {
    self.worlds.values().sum()
  }
}

/// The list within the caps; the places left are filled with those they turned away. `twice`: how often the
/// listener follows an artist with the same one, and the artist of the current song.
pub(crate) fn fill(
  mut pool: Vec<Ranked>,
  caps: &Caps,
  twice: Option<(f64, u32)>,
  rng: &mut Rng,
) -> Vec<Ranked> {
  let places = caps.places;
  let mut out: Vec<Ranked> = Vec::new();
  let mut taken = Taken::default();
  let mut previous = twice.map_or(NONE, |t| t.1);
  while out.len() < places {
    let free = |r: &Ranked| !taken.artist_full(caps, r) && !taken.world_full(caps, r);
    let wanted = twice.map(|t| rng.unit() < t.0);
    let next = wanted
      .and_then(|again| {
        pool
          .iter()
          .position(|r| free(r) && (r.artist == previous && r.artist != NONE) == again)
      })
      .or_else(|| pool.iter().position(free));
    let Some(next) = next else {
      break;
    };
    let one = pool.remove(next);
    taken.add(caps, &one);
    previous = one.artist;
    out.push(one);
  }
  let left = places - out.len();
  out.extend(pool.into_iter().take(left));
  out
}

/// `few` spread evenly among `most`, each side in its order.
pub fn spread<T>(most: Vec<T>, few: Vec<T>) -> Vec<T> {
  let (count, total) = (few.len(), most.len() + few.len());
  let (mut most, mut few) = (most.into_iter(), few.into_iter());
  (0..total)
    .filter_map(|place| {
      if (place + 1) * count / total > place * count / total {
        few.next()
      } else {
        most.next()
      }
    })
    .collect()
}

/// What came after the listens of `group` in their sessions, weighted by what each was worth.
pub(crate) fn links(table: &Table, view: &State, group: u32) -> Links {
  let mut links = Links::default();
  let mut at = view
    .cards
    .get(group as usize)
    .map_or(NONE, |c| c.last_entry);
  let mut listens = 0;
  while listens < LOOKED_BACK {
    let Some(from) = view.journal.get(at as usize) else {
      break;
    };
    let here = at as usize;
    at = from.prev;
    if from.value <= 0.0 || from.is(flag::SUMMED) {
      continue;
    }
    listens += 1;
    let after = view
      .journal
      .iter_from(here + 1)
      .take(LOOKED_AHEAD)
      .filter(|e| e.session == from.session && e.value >= crate::card::COUNTS)
      .take(10);
    for (n, entry) in after.enumerate() {
      let Some(next) = table.songs.get(entry.song as usize).map(|s| s.group) else {
        continue;
      };
      let value = f64::from(entry.value);
      *links.around.entry(next).or_default() += value;
      links.around_total += value;
      if n == 0 {
        *links.next.entry(next).or_default() += value;
        links.next_total += value;
      }
    }
  }
  links
}
