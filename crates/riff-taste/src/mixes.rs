//! The mixes of the home: the moment of the day, what is on repeat, what is worth hearing again, then one per world.
//! A song taken by one is not left for the next, unless the library is too small for that.

use crate::engine::{Asked, Engine};
use crate::facts::{Now, Pick, Usage, Why, WorldId};
use crate::fresh::{self, Found};
use crate::list::{self, Caps, Gate, Ranked, Rng, Taken};
use crate::score::Signal;
use crate::song::SongId;
use crate::state::State;
use std::collections::{BTreeMap, BTreeSet};

/// Under so many known songs, a song may be in several mixes.
const SMALL: usize = 60;
/// A shorter mix is none.
const MIN_SONGS: usize = 8;
const WORLDS: usize = 6;
/// Songs of a world told to name it.
const MEMBERS: usize = 200;
/// Listens of the last thirty days, faded, under which a song is not on repeat.
const REPEAT_PLAYS: f64 = 1.5;
/// Listens that make a song worth hearing again, liked or not.
const AGAIN_LISTENS: u32 = 5;
const QUIET_MS: i64 = 30 * 86_400_000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mixes {
  pub moment: Vec<Pick>,
  pub repeat: Vec<Pick>,
  pub again: Vec<Pick>,
  /// The worlds, the one most listened to on this device first.
  pub worlds: Vec<WorldMix>,
}

impl Mixes {
  /// Every song of every mix, in their order.
  pub fn picks(&self) -> impl Iterator<Item = &Pick> {
    let lists = [&self.moment, &self.repeat, &self.again];
    let worlds = self.worlds.iter().map(|world| &world.picks);
    lists.into_iter().chain(worlds).flatten()
  }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorldMix {
  pub world: WorldId,
  pub picks: Vec<Pick>,
  /// Its known songs, the most listened first: what a name is made of.
  pub members: Vec<SongId>,
  /// Its pages mostly have no lyrics.
  pub beats: bool,
}

/// The mixes as they are served, one after the other.
struct Service<'a> {
  engine: &'a Engine,
  view: &'a State,
  asked: &'a Asked<'a>,
  now: &'a Now<'a>,
  places: usize,
  /// Places of new songs in a mix that has some.
  new_places: usize,
  /// The songs never heard, looked for once for all the mixes.
  found: Vec<Found>,
  /// The song each new one was found beside, by group.
  sources: BTreeMap<u32, u32>,
  /// Groups already served, unless the library is small.
  served: BTreeSet<u32>,
  small: bool,
  rng: Rng,
}

/// Moves to `out`, in their order, songs of `pool` until it holds `until`, within the caps if `capped`.
fn take(
  pool: &mut Vec<Ranked>,
  out: &mut Vec<Ranked>,
  until: usize,
  caps: &Caps,
  taken: &mut Taken,
  capped: bool,
) {
  pool.retain(|one| {
    let full = capped && (taken.artist_full(caps, one) || taken.world_full(caps, one));
    if out.len() >= until || full {
      return true;
    }
    taken.add(caps, one);
    out.push(*one);
    false
  });
}

impl Service<'_> {
  fn free(&self, list: impl Iterator<Item = Ranked>) -> Vec<Ranked> {
    list
      .filter(|one| !self.served.contains(&one.group))
      .collect()
  }

  /// Drawn, within the caps, with `wanted` new songs spread among the known ones. `current`: a song whose world has no
  /// cap. `makeup`: new songs take the places the known ones leave.
  fn compose(
    &mut self,
    known: Vec<Ranked>,
    new: Vec<Ranked>,
    wanted: usize,
    current: Option<u32>,
    makeup: bool,
  ) -> Vec<Ranked> {
    let (table, places) = (&self.engine.table, self.places);
    let mut known = list::draw(table, known, places, self.now, true, &mut self.rng);
    let mut new = list::draw(table, new, places, self.now, false, &mut self.rng);
    let caps = Caps {
      view: self.view,
      worlds: &self.engine.worlds,
      current,
      places,
      at: &self.asked.at,
    };
    let mut taken = Taken::default();
    let (mut old, mut fresh) = (Vec::new(), Vec::new());
    let wanted = wanted.min(places);
    take(&mut new, &mut fresh, wanted, &caps, &mut taken, true);
    for capped in [true, false] {
      let until = places - fresh.len();
      take(&mut known, &mut old, until, &caps, &mut taken, capped);
    }
    if makeup {
      for capped in [true, false] {
        let until = places - old.len();
        take(&mut new, &mut fresh, until, &caps, &mut taken, capped);
      }
    }
    list::spread(old, fresh)
  }

  /// The picks of a mix, whose songs are then served; nothing, and nothing served, if there are too few.
  fn serve(&mut self, mix: Vec<Ranked>, why: impl Fn(&Ranked) -> Why) -> Vec<Pick> {
    if mix.len() < MIN_SONGS {
      return Vec::new();
    }
    if !self.small {
      self.served.extend(mix.iter().map(|one| one.group));
    }
    mix
      .iter()
      .filter_map(|one| {
        let song = self.engine.table.songs.get(one.song as usize)?;
        let beside = self
          .sources
          .get(&one.group)
          .map(|&source| self.engine.table.songs.get(source as usize));
        Some(Pick {
          song: song.id.clone(),
          world: self.engine.worlds.of(one.group),
          why: match beside {
            Some(source) => source.map_or(Why::Library, |s| Why::Beside(s.id.clone())),
            None => why(one),
          },
        })
      })
      .collect()
  }

  fn moment(&mut self, known: &[Ranked]) -> Vec<Pick> {
    let (engine, view, asked) = (self.engine, self.view, self.asked);
    let hour = |one: &Ranked| {
      let x = engine.signals(view, asked, one.group)?;
      let [own, world] = [Signal::Hour, Signal::WorldHour].map(|s| x[s as usize] > 0.0);
      (own || world).then_some(if own { Signal::Hour } else { Signal::WorldHour })
    };
    let hourly = self.free(known.iter().copied().filter(|one| hour(one).is_some()));
    // New songs alone say nothing of the moment.
    if hourly.is_empty() {
      return Vec::new();
    }
    let new = self.free(self.found.iter().map(|one| one.ranked));
    let mix = self.compose(hourly, new, self.new_places, None, false);
    self.serve(mix, |one| Why::Signal(hour(one).unwrap_or(Signal::Hour)))
  }

  /// Momentum and strength of the last month, no draw.
  fn repeat(&mut self, known: &[Ranked]) -> Vec<Pick> {
    let (engine, view, asked) = (self.engine, self.view, self.asked);
    let weight = |signal| engine.weights.get(signal, Usage::Home);
    let burst = known.iter().filter_map(|one| {
      let card = view.cards.get(one.group as usize)?;
      if card.plays(1, asked.at.decay[1]) < REPEAT_PLAYS {
        return None;
      }
      let x = engine.signals(view, asked, one.group)?;
      let [burst, month] = [Signal::Burst3, Signal::Plays30].map(|s| weight(s) * x[s as usize]);
      (x[Signal::Burst3 as usize] > 0.0).then_some(Ranked {
        score: burst + month,
        ..*one
      })
    });
    let mut mix = self.free(burst);
    mix.sort_unstable_by(|a, b| list::order(&engine.table, a, b));
    mix.truncate(self.places);
    self.serve(mix, |_| Why::Signal(Signal::Burst3))
  }

  /// Liked or often heard, and nothing of it for thirty days. Never a Christmas song, whatever the season.
  fn again(&mut self, known: &[Ranked]) -> Vec<Pick> {
    let (engine, view, asked) = (self.engine, self.view, self.asked);
    let since = self.now.at.ms.saturating_sub(QUIET_MS);
    let like = engine.weights.get(Signal::Liked, Usage::Home);
    let left = known.iter().filter_map(|one| {
      let card = view.cards.get(one.group as usize)?;
      let of = engine.table.groups.get(one.group as usize)?;
      let loved = of.liked.is_some() || card.listens >= AGAIN_LISTENS;
      let heard = |&song: &u32| view.heard.get(song as usize).is_some_and(|&ms| ms > since);
      // A share of a total has no last sound, only its date on the card.
      let lately = card.last > asked.at.t - (QUIET_MS / 3_600_000) as f64;
      if !loved || of.christmas || lately || of.members.iter().any(heard) {
        return None;
      }
      let often = (0.15 + card.plays(2, asked.at.decay[2])).ln();
      Some(Ranked {
        score: often + like * f64::from(u8::from(of.liked.is_some())),
        ..*one
      })
    });
    let pool = self.free(left);
    let mix = self.compose(pool, Vec::new(), 0, None, false);
    self.serve(mix, |_| Why::Signal(Signal::Plays180))
  }

  /// The mix of one world, `None` when it has too little left.
  fn world(&mut self, world: WorldId, known: &[Ranked]) -> Option<WorldMix> {
    let worlds = &self.engine.worlds;
    let inside = |one: &Ranked| worlds.of(one.group) == world;
    let old = self.free(known.iter().copied().filter(inside));
    let new = self.free(self.found.iter().map(|one| one.ranked).filter(inside));
    if old.len() + new.len() < MIN_SONGS {
      return None;
    }
    // A list of one world has no cap of worlds.
    let current = old.first().or_else(|| new.first()).map(|one| one.group);
    let mix = self.compose(old, new, self.new_places, current, true);
    let picks = self.serve(mix, |_| Why::Signal(Signal::WorldDevice));
    if picks.is_empty() {
      return None;
    }
    let (members, beats) = self.members(world);
    Some(WorldMix {
      world,
      picks,
      members,
      beats,
    })
  }

  /// The known songs of a world, the most listened first, and whether they are mostly without lyrics.
  fn members(&self, world: WorldId) -> (Vec<SongId>, bool) {
    let (table, view) = (&self.engine.table, self.view);
    let heard = |song: u32| view.heard.get(song as usize).copied().unwrap_or(i64::MIN);
    let cards = view.cards.iter_from(0).zip(&table.groups);
    let mut members: Vec<(f64, &SongId, u32)> = (0..)
      .zip(cards)
      .filter(|&(group, (card, of))| {
        !of.refused && (card.any || of.liked.is_some()) && self.engine.worlds.of(group) == world
      })
      .filter_map(|(group, (card, of))| {
        // The version last heard is the one the log can tell the artist of.
        let mut last: Option<u32> = None;
        for &song in &of.members {
          if last.is_none_or(|held| heard(song) > heard(held)) {
            last = Some(song);
          }
        }
        let id = &table.songs.get(last? as usize)?.id;
        Some((card.plays(2, self.asked.at.decay[2]), id, group))
      })
      .collect();
    members.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    members.truncate(MEMBERS);
    let told = members.iter().filter_map(|&(_, _, group)| {
      let of = table.groups.get(group as usize)?;
      let mut songs = of.members.iter();
      songs.find_map(|&song| table.songs.get(song as usize)?.lyrics)
    });
    let (mut without, mut all) = (0, 0);
    for lyrics in told {
      without += usize::from(!lyrics);
      all += 1;
    }
    let ids = members.into_iter().map(|(_, id, _)| id.clone()).collect();
    (ids, without * 2 > all)
  }
}

impl Engine {
  /// The mixes of the day, `places` songs each at most. The session and what plays say nothing of them.
  #[must_use]
  pub fn mixes(&self, now: &Now, places: usize) -> Mixes {
    let view = self.view(now.at);
    let now = Now {
      session: &[],
      usage: Usage::Home,
      ..*now
    };
    let asked = self.asked(&view, &now);
    let (known, _) = self.candidates(&view, &asked, Usage::Home);
    let gate = Gate::new(&self.table, &view, &now).of_new();
    let mut found = fresh::found(&self.table, &view, &asked.at, &gate);
    found.retain(|one| !now.discover || one.new_artist);
    let cards = view.cards.iter_from(0).zip(&self.table.groups);
    let size = cards
      .filter(|(card, of)| !of.members.is_empty() && (card.any || of.liked.is_some()))
      .count();
    let share = fresh::share(&view, now.at.ms);
    let mut service = Service {
      engine: self,
      view: &view,
      asked: &asked,
      now: &now,
      places,
      new_places: (places as f64 * share).round() as usize,
      sources: found
        .iter()
        .map(|one| (one.ranked.group, one.source))
        .collect(),
      found,
      served: BTreeSet::new(),
      small: size < SMALL,
      rng: Rng::new(&now),
    };
    let moment = service.moment(&known);
    let repeat = service.repeat(&known);
    let again = service.again(&known);
    let mut worlds = Vec::new();
    for world in self.worlds.ranked(&asked.at) {
      if worlds.len() == WORLDS {
        break;
      }
      worlds.extend(service.world(world, &known));
    }
    Mixes {
      moment,
      repeat,
      again,
      worlds,
    }
  }
}
