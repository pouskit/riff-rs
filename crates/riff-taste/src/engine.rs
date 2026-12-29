//! The engine: built from the facts, told each new listen, asked for lists.

use crate::card::NONE;
use crate::facts::{Facts, Now, Pick, Usage, Why, WorldId};
use crate::fresh;
use crate::learn::{Sessions, teaches};
use crate::list::{self, Gate, Ranked, Rng};
use crate::listen::{Listen, Moment};
use crate::same::Table;
use crate::score::{At, Links, Session, Signal, Subject, Weights, signals};
use crate::song::{Page, Song, SongId};
use crate::state::{Config, State, shares};
use crate::worlds::{SUNDRY, Worlds};
use std::borrow::Cow;
use std::collections::BTreeSet;

const HOUR_MS: f64 = 3_600_000.0;
const DAY_MS: i64 = 86_400_000;
/// How far past the origin a listen is still taken: further, the forward sums would overflow one day.
pub(crate) const HEARD_AHEAD: i64 = 366 * DAY_MS;
/// How far before the origin a question can be asked: the oldest choice a replay learns from. Further, the sums
/// brought back to that moment would overflow in the same way.
const ASKED_BACK: i64 = 5 * 366 * DAY_MS;
/// Choices learned again by a replay: what came before them is forgotten by then.
const REPLAYED: usize = 3000;
/// Times the worlds are made again during a replay, at most or so.
const RENEWED: i64 = 50;

/// What a question is answered from.
pub(crate) struct Asked<'a> {
  pub(crate) at: At,
  gate: Gate<'a>,
  links: Links,
  /// Group of the current song, its artist, the artists of the session and the number of known songs.
  current: Option<u32>,
  artist: u32,
  artists: BTreeSet<u32>,
  known: usize,
}

pub struct Engine {
  pub(crate) table: Table,
  pub(crate) state: State,
  pub(crate) worlds: Worlds,
  pub(crate) weights: Weights,
  pub(crate) config: Config,
  pub(crate) sessions: Sessions,
  /// What the draws of the choices know each entry of the table by.
  pub(crate) keys: Vec<u64>,
}

impl Engine {
  /// Everything from zero: an empty engine, then each listen in order as [`Engine::hear`] takes them.
  #[must_use]
  pub fn rebuild(facts: &Facts, weights: Weights) -> Self {
    Self::replay(facts, weights, i64::MAX)
  }

  /// [`Engine::rebuild`], and the choices made after `since_ms` are learned again on the way, the last ones if there
  /// are too many: the weights end as if the engine had been told of each when it was made.
  #[must_use]
  pub fn replay(facts: &Facts, weights: Weights, since_ms: i64) -> Self {
    let config = Config {
      origin: facts.now.ms,
      here: facts.device,
      rest_days: facts.rest_days,
    };
    let mut table = Table::new(facts.refused_artists);
    for song in facts.songs {
      table.describe(song);
    }
    for owned in facts.library {
      let song = table.intern(&owned.song);
      let folder = owned.folder.as_deref().map(|f| table.folder(f));
      let info = &mut table.songs[song as usize];
      info.library = true;
      info.folder = folder.unwrap_or(NONE);
    }
    for id in facts.gone {
      let song = table.intern(id);
      table.songs[song as usize].gone = true;
    }
    for (rank, id) in (0..).zip(facts.liked) {
      let song = table.intern(id);
      table.songs[song as usize].liked.get_or_insert(rank);
    }
    for id in facts.refused {
      let song = table.intern(id);
      table.songs[song as usize].refused = true;
    }
    for id in facts.covers {
      let song = table.intern(id);
      table.songs[song as usize].covered = true;
    }
    for page in facts.pages {
      table.open(page);
    }

    let in_time = |ms: i64| ms.saturating_sub(config.origin) <= DAY_MS;
    let mut listens: Vec<&Listen> = facts
      .listens
      .iter()
      .filter(|l| in_time(l.start.ms))
      .collect();
    listens
      .sort_by(|a, b| (a.start.ms, a.device.id, &a.song).cmp(&(b.start.ms, b.device.id, &b.song)));
    listens
      .dedup_by(|a, b| (a.start.ms, a.device.id, &a.song) == (b.start.ms, b.device.id, &b.song));
    let oldest = config.origin.saturating_sub(ASKED_BACK);
    let to_learn = |l: &Listen| l.start.ms > since_ms && l.start.ms >= oldest && teaches(l, &[]);
    let choices = listens.iter().rev().filter(|l| to_learn(l));
    let first = choices.take(REPLAYED).last().map(|l| l.start.ms);
    // Every day, as when the choices were made, unless they span too many.
    let span = config.origin.saturating_sub(first.unwrap_or(config.origin));
    let days = (span / DAY_MS / RENEWED).max(1);
    for listen in &listens {
      table.intern(&listen.song);
    }
    let mut summed: Vec<(i64, u32, f32)> = Vec::new();
    for total in facts.totals {
      let song = table.intern(&total.song);
      summed.extend(
        shares(total)
          .filter(|s| in_time(s.0))
          .map(|(ms, value)| (ms, song, value)),
      );
    }
    summed.sort_by(|a, b| {
      let id = |song: u32| &table.songs[song as usize].id;
      (a.0, id(a.1)).cmp(&(b.0, id(b.1)))
    });
    table.join_all();

    let mut state = State::default();
    state.grow(&table);
    let mut engine = Self {
      worlds: Worlds::new(&table, &state),
      table,
      state,
      weights,
      config,
      sessions: Sessions::default(),
      keys: Vec::new(),
    };
    let mut summed = summed.into_iter().peekable();
    for listen in listens {
      while let Some(share) = summed.next_if(|s| s.0 <= listen.start.ms) {
        engine.state.sum(share);
        engine.state.settle(&engine.table, config, None);
      }
      if first.is_some_and(|first| listen.start.ms >= first) {
        engine.worlds.renew(&engine.table, &engine.state, days);
        engine.lesson(listen, &[]);
      }
      engine.take(listen);
    }
    for share in summed {
      engine.state.sum(share);
      engine.state.settle(&engine.table, config, None);
    }
    engine.worlds = Worlds::new(&engine.table, &engine.state);
    engine
  }

  /// A listen of a song already in the table.
  fn take(&mut self, listen: &Listen) {
    self.sessions.hear(listen);
    self.state.push(&self.table, listen);
    self.state.settle(&self.table, self.config, None);
  }

  /// A closed listen. One starting a year after the engine was built is ignored.
  pub fn hear(&mut self, listen: &Listen) {
    if listen.start.ms.saturating_sub(self.config.origin) > HEARD_AHEAD {
      return;
    }
    self.table.intern(&listen.song);
    self.state.grow(&self.table);
    self.take(listen);
    self.worlds.renew(&self.table, &self.state, 1);
  }

  /// Whether the title and the length of a song are known: what a listen of it is worth depends on them.
  #[must_use]
  pub fn has_met(&self, id: &SongId) -> bool {
    let song = self.table.find(id);
    let info = song.and_then(|song| self.table.songs.get(song as usize));
    info.is_some_and(|info| info.titled && info.seconds.is_some())
  }

  /// A song described after the fact.
  pub fn meet(&mut self, song: &Song) {
    let at = self.table.intern(&song.id);
    let artist = |table: &Table| table.songs.get(at as usize).map_or(NONE, |s| s.artist);
    let old_artist = artist(&self.table);
    let old = self.table.bucket(at);
    self.table.describe(song);
    let mut sharing = self.table.bucket(at);
    sharing.extend(&old);
    sharing.push(at);
    let groups = |table: &Table| {
      sharing
        .iter()
        .map(|&s| table.songs.get(s as usize).map_or(NONE, |s| s.group))
        .collect::<Vec<_>>()
    };
    let grouped = groups(&self.table);
    self.table.join(at);
    if let Some(&other) = old.iter().find(|&&s| s != at) {
      self.table.join(other);
    }
    self.table.season(at);
    self.state.grow(&self.table);
    let played = |s: u32| {
      let started = self.state.started.get(s as usize);
      started.is_some_and(|&ms| ms != i64::MIN)
    };
    let new_artist = artist(&self.table);
    let regrouped = groups(&self.table) != grouped;
    let renamed = old_artist != NONE && old_artist != new_artist;
    if (regrouped || renamed) && sharing.iter().any(|&s| played(s)) {
      self.state.recount(&self.table);
    } else if old_artist == NONE && new_artist != NONE && played(at) {
      self.state.credit(&self.table, at);
    }
  }

  /// A page received after the fact.
  pub fn open(&mut self, page: &Page) {
    let source = self.table.open(page);
    self.state.grow(&self.table);
    if let Some(group) = self.table.songs.get(source as usize).map(|s| s.group) {
      self.table.sum_up(group as usize);
    }
  }

  /// The state once everything that waits is settled with `at` as the next gesture.
  pub(crate) fn view(&self, at: Moment) -> Cow<'_, State> {
    if self.state.queue.is_empty() {
      return Cow::Borrowed(&self.state);
    }
    let mut state = self.state.clone();
    state.settle(&self.table, self.config, Some(at.ms));
    Cow::Owned(state)
  }

  pub(crate) fn moment(&self, view: &State, at: Moment) -> At {
    let t = at.ms.saturating_sub(self.config.origin) as f64 / HOUR_MS;
    let turns_at = view.gestures.quiet(at.day(0)).turns_at;
    At::new(
      t.max(-(ASKED_BACK as f64) / HOUR_MS),
      at.day(turns_at),
      at.hour(),
      self.config.rest_days.contains(&at.weekday(turns_at)),
      &view.common,
    )
  }

  pub(crate) fn asked<'a>(&'a self, view: &'a State, now: &'a Now<'a>) -> Asked<'a> {
    let artist_of = |group: u32| {
      self
        .table
        .groups
        .get(group as usize)
        .map_or(NONE, |g| g.artist)
    };
    let current = now.session.last().and_then(|id| self.table.group_of(id));
    let artists = now
      .session
      .iter()
      .filter_map(|id| self.table.group_of(id))
      .map(artist_of)
      .filter(|&a| a != NONE)
      .collect();
    let known = current.map_or(0, |_| {
      let cards = view.cards.iter_from(0).zip(&self.table.groups);
      cards
        .filter(|(c, g)| !g.members.is_empty() && (c.any || g.liked.is_some()))
        .count()
    });
    Asked {
      at: self.moment(view, now.at),
      gate: Gate::new(&self.table, view, now),
      links: current.map_or_else(Links::default, |g| list::links(&self.table, view, g)),
      current,
      artist: current.map_or(NONE, artist_of),
      artists,
      known,
    }
  }

  pub(crate) fn signals(&self, view: &State, asked: &Asked, group: u32) -> Option<[f64; 22]> {
    let card = view.cards.get(group as usize)?;
    let of = self.table.groups.get(group as usize)?;
    let session = asked.current.map(|_| {
      let all = f64::from(view.common.listens.max(1));
      let floor = 1.0 / (3.0 * asked.known.max(1) as f64);
      Session {
        links: &asked.links,
        share: (f64::from(card.listens) / all).max(floor),
        same_artist: of.artist == asked.artist && of.artist != NONE,
        artist_heard: asked.artists.contains(&of.artist),
      }
    });
    let subject = Subject {
      group,
      card,
      artist: view
        .artists
        .get(of.artist as usize)
        .copied()
        .unwrap_or_default(),
      liked: of.liked.is_some(),
      session,
      world: self.worlds.signals(group, asked.current, view, &asked.at),
    };
    Some(signals(&subject, &asked.at, &view.common))
  }

  /// Every known song that may be proposed, and the sum of each signal over them.
  pub(crate) fn candidates(
    &self,
    view: &State,
    asked: &Asked,
    usage: Usage,
  ) -> (Vec<Ranked>, [f64; 22]) {
    let mut out = Vec::new();
    let mut sums = [0.0; 22];
    let cards = view.cards.iter_from(0).zip(&self.table.groups);
    for (group, (card, of)) in (0..).zip(cards) {
      if of.members.is_empty() || !card.any && of.liked.is_none() {
        continue;
      }
      let Some(song) = asked.gate.pass(group, |_| true) else {
        continue;
      };
      let Some(x) = self.signals(view, asked, group) else {
        continue;
      };
      for (sum, value) in sums.iter_mut().zip(x) {
        *sum += value;
      }
      out.push(Ranked {
        score: self.weights.score(&x, usage),
        tie: of.liked.filter(|_| !card.any).unwrap_or(NONE),
        song,
        group,
        artist: of.artist,
      });
    }
    (out, sums)
  }

  /// Known songs for `places` places.
  #[must_use]
  pub fn known(&self, now: &Now, places: usize) -> Vec<Pick> {
    let view = self.view(now.at);
    let asked = self.asked(&view, now);
    let (candidates, sums) = self.candidates(&view, &asked, now.usage);
    let count = candidates.len().max(1) as f64;
    let means = sums.map(|s| s / count);
    let mut rng = Rng::new(now);
    let pool = list::draw(&self.table, candidates, places, now, true, &mut rng);
    // After a song, an artist comes twice in a row as often as in the listener's own lists.
    let twice = (now.usage == Usage::Next && asked.current.is_some()).then(|| {
      let common = &view.common;
      let often = (f64::from(common.same_artist) + 5.0) / (f64::from(common.pairs) + 10.0);
      (often, asked.artist)
    });
    let caps = list::Caps {
      view: &view,
      worlds: &self.worlds,
      current: asked.current,
      places,
      at: &asked.at,
    };
    list::fill(pool, &caps, twice, &mut rng)
      .into_iter()
      .filter_map(|one| {
        let x = self.signals(&view, &asked, one.group)?;
        let lift =
          |s: &Signal| self.weights.get(*s, now.usage) * (x[*s as usize] - means[*s as usize]);
        // The first of equal signals.
        let why = Signal::ALL
          .into_iter()
          .rev()
          .max_by(|a, b| lift(a).total_cmp(&lift(b)))?;
        Some(Pick {
          song: self.table.songs.get(one.song as usize)?.id.clone(),
          world: self.worlds.of(one.group),
          why: Why::Signal(why),
        })
      })
      .collect()
  }

  /// Songs never heard for `places` places.
  #[must_use]
  pub fn fresh(&self, now: &Now, places: usize) -> Vec<Pick> {
    let view = self.view(now.at);
    let at = self.moment(&view, now.at);
    let current = now.session.last().and_then(|id| self.table.group_of(id));
    let caps = list::Caps {
      view: &view,
      worlds: &self.worlds,
      current,
      places,
      at: &at,
    };
    fresh::picks(&self.table, &caps, &at, now)
  }

  /// Every known song that may be proposed, best first, without cap nor draw.
  #[must_use]
  pub fn notes(&self, now: &Now) -> Vec<(SongId, f64)> {
    let view = self.view(now.at);
    let asked = self.asked(&view, now);
    let (mut candidates, _) = self.candidates(&view, &asked, now.usage);
    candidates.sort_unstable_by(|a, b| list::order(&self.table, a, b));
    candidates
      .into_iter()
      .filter_map(|r| Some((self.table.songs.get(r.song as usize)?.id.clone(), r.score)))
      .collect()
  }

  /// The note of each of these songs, may it be proposed or not, the lowest there is for one heard or skipped a moment
  /// ago. `None`: nothing is known of what the listener thinks of it.
  #[must_use]
  pub fn notes_of(&self, now: &Now, songs: &[SongId]) -> Vec<Option<f64>> {
    let view = self.view(now.at);
    let asked = self.asked(&view, now);
    let note = |id: &SongId| {
      let group = self.table.group_of(id)?;
      let of = self.table.groups.get(group as usize)?;
      if asked.gate.just_heard(of) {
        return Some(f64::NEG_INFINITY);
      }
      let card = view.cards.get(group as usize)?;
      if !card.any && card.skips <= 0.0 && of.liked.is_none() {
        return None;
      }
      let x = self.signals(&view, &asked, group)?;
      Some(self.weights.score(&x, now.usage))
    };
    songs.iter().map(note).collect()
  }

  /// The world of a song, the sundry one for a song never met. Its number is that of [`Pick::world`].
  #[must_use]
  pub fn world_of(&self, id: &SongId) -> WorldId {
    let group = self.table.group_of(id);
    group.map_or(SUNDRY, |group| self.worlds.of(group))
  }

  /// The first artist of a song, as a number of this engine.
  #[must_use]
  pub fn artist_of(&self, id: &SongId) -> Option<u32> {
    let group = self.table.groups.get(self.table.group_of(id)? as usize)?;
    Some(group.artist).filter(|&artist| artist != NONE)
  }

  /// Share of new songs in what follows a list.
  #[must_use]
  pub fn fresh_share(&self, now: &Now) -> f64 {
    fresh::share(&self.view(now.at), now.at.ms)
  }

  #[must_use]
  pub const fn weights(&self) -> &Weights {
    &self.weights
  }
}
