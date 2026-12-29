//! Songs never heard: the neighbours of the known ones, and the files of the library never played.

use crate::card::{COUNTS, NONE, flag};
use crate::facts::{Now, Pick, Why};
use crate::list::{self, Caps, Gate, Ranked, Rng, Taken};
use crate::same::{Info, Table};
use crate::score::At;
use crate::state::State;
use std::collections::{BTreeMap, BTreeSet};

/// Rank a neighbour is damped by, and the rank a file of the library counts as.
const DAMPING: f64 = 8.0;
const FILE_RANK: f64 = 25.0;
const PER_SOURCE: usize = 8;

pub(crate) struct Found {
  /// Best first, its score the logarithm of the formula.
  pub ranked: Ranked,
  /// The known song that weighs the most, `NONE` for a file found by its artist or folder alone.
  pub source: u32,
  pub new_artist: bool,
}

fn fits(info: &Info) -> bool {
  !info.upload || info.seconds.is_some_and(|s| (60..=900).contains(&s))
}

pub(crate) fn found(table: &Table, view: &State, at: &At, gate: &Gate) -> Vec<Found> {
  let songs = table.groups.len();
  let mut sum = vec![0.0; songs];
  let mut best = vec![(0.0, NONE); songs];
  let mut rank = vec![usize::MAX; songs];
  let mut touched: Vec<(u32, u32)> = Vec::new();
  let (mut artists, mut folders, mut both) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
  let id = |song: u32| table.songs.get(song as usize).map(|s| &s.id);
  for (card, group) in view.cards.iter_from(0).zip(&table.groups) {
    let weight = card.plays(1, at.decay[1]).sqrt();
    if weight <= 0.0 || group.members.is_empty() {
      continue;
    }
    let mut folder = NONE;
    for &member in &group.members {
      let Some(info) = table.songs.get(member as usize) else {
        continue;
      };
      folder = folder.min(info.folder);
      for (place, &neighbour) in info.neighbours().iter().enumerate() {
        let Some(other) = table.songs.get(neighbour as usize).map(|s| s.group) else {
          continue;
        };
        let Some(held) = rank.get_mut(other as usize) else {
          continue;
        };
        if *held == usize::MAX {
          touched.push((other, member));
        }
        *held = (*held).min(place);
      }
    }
    for (other, source) in touched.drain(..) {
      let other = other as usize;
      let share = weight / (rank[other] as f64 + DAMPING);
      rank[other] = usize::MAX;
      sum[other] += share;
      let (top, held) = best[other];
      if share > top || share == top && id(source) < id(held) {
        best[other] = (share, source);
      }
    }
    for (sums, key) in [(&mut artists, group.artist), (&mut folders, folder)] {
      if key != NONE {
        *sums.entry(key).or_insert(0.0) += weight;
      }
    }
    if group.artist != NONE && folder != NONE {
      *both.entry((group.artist, folder)).or_insert(0.0) += weight;
    }
  }
  // A like makes an artist known, heard or not.
  let liked: BTreeSet<u32> = table
    .groups
    .iter()
    .filter(|g| g.liked.is_some() && g.artist != NONE)
    .map(|g| g.artist)
    .collect();
  let mut out = Vec::new();
  for (group, ((card, of), &(_, source))) in view
    .cards
    .iter_from(0)
    .zip(&table.groups)
    .zip(&best)
    .enumerate()
  {
    let members = || {
      of.members
        .iter()
        .filter_map(|&s| table.songs.get(s as usize))
    };
    if card.played || of.liked.is_some() || members().any(|i| i.covered) {
      continue;
    }
    let mut total = sum[group];
    if let Some(file) = members().find(|i| i.library) {
      let of_artist = artists.get(&of.artist).copied().unwrap_or(0.0);
      let of_folder = folders.get(&file.folder).copied().unwrap_or(0.0);
      let of_both = both.get(&(of.artist, file.folder)).copied().unwrap_or(0.0);
      total += (of_artist + of_folder - of_both).max(0.0) / (FILE_RANK + DAMPING);
    }
    if total <= 0.0 {
      continue;
    }
    let group = group as u32;
    let Some(song) = gate.pass(group, fits) else {
      continue;
    };
    let artist = view.artists.get(of.artist as usize).copied();
    let month = artist.map_or(0.0, |a| a.month * at.decay[1]);
    out.push(Found {
      ranked: Ranked {
        score: (total * (1.0 + month).sqrt()).ln(),
        tie: NONE,
        song,
        group,
        artist: of.artist,
      },
      source,
      new_artist: !liked.contains(&of.artist) && artist.is_none_or(|a| !a.heard),
    });
  }
  out
}

pub(crate) fn picks(table: &Table, caps: &Caps, at: &At, now: &Now) -> Vec<Pick> {
  let (view, places) = (caps.view, caps.places);
  let gate = Gate::new(table, view, now).of_new();
  let mut rng = Rng::new(now);
  let mut sources = BTreeMap::new();
  let (mut new, mut old) = (Vec::new(), Vec::new());
  for one in found(table, view, at, &gate) {
    sources.insert(one.ranked.group, one.source);
    if one.new_artist {
      new.push(one.ranked);
    } else if !now.discover {
      old.push(one.ranked);
    }
  }
  let mut new = list::draw(table, new, places, now, false, &mut rng);
  let mut old = list::draw(table, old, places, now, false, &mut rng);

  let mut out: Vec<Ranked> = Vec::new();
  let mut taken = Taken::default();
  let mut by_source: BTreeMap<u32, usize> = BTreeMap::new();
  // Moves from `pool` what the caps allow, up to `wanted` songs.
  let mut take = |pool: &mut Vec<Ranked>, wanted: usize, any_artist: bool| {
    let mut added = 0;
    pool.retain(|one| {
      if added == wanted || out.len() == places {
        return true;
      }
      let source = sources
        .get(&one.group)
        .and_then(|&s| table.songs.get(s as usize))
        .map(|s| s.group);
      let full = source.is_some_and(|s| by_source.get(&s) >= Some(&PER_SOURCE))
        || taken.world_full(caps, one)
        || !any_artist && taken.artist_full(caps, one);
      if full {
        return true;
      }
      taken.add(caps, one);
      if let Some(source) = source {
        *by_source.entry(source).or_default() += 1;
      }
      out.push(*one);
      added += 1;
      false
    });
  };
  // A third of the places for artists never heard, and each side completes the other.
  let third = if now.discover {
    places
  } else {
    places.div_ceil(3)
  };
  take(&mut new, third, false);
  take(&mut old, places - third, false);
  for any_artist in [false, true] {
    take(&mut new, places, any_artist);
    take(&mut old, places, any_artist);
  }
  out.sort_unstable_by(|a, b| list::order(table, a, b));
  out
    .into_iter()
    .filter_map(|one| {
      let id = |song: u32| table.songs.get(song as usize).map(|s| s.id.clone());
      let source = sources.get(&one.group).copied().unwrap_or(NONE);
      Some(Pick {
        song: id(one.song)?,
        world: caps.worlds.of(one.group),
        why: id(source).map_or(Why::Library, Why::Beside),
      })
    })
    .collect()
}

/// Share of new songs in what follows a list, from the last sixty days of this device.
pub(crate) fn share(view: &State, now_ms: i64) -> f64 {
  let from = now_ms.saturating_sub(60 * 86_400_000);
  let until = now_ms.saturating_add(86_400_000);
  let (mut listens, mut new) = (0_u32, 0_u32);
  // By known or new: what Riff chained, listened to and skipped.
  let mut chained = [[0_u32; 2]; 2];
  for e in view.journal.iter_from(0) {
    if !e.is(flag::HERE)
      || e.is(flag::ABSORBED)
      || e.is(flag::SUMMED)
      || e.ms < from
      || e.ms > until
    {
      continue;
    }
    let is_new = e.is(flag::NEW);
    if e.is(flag::CHAINED) {
      let of = &mut chained[usize::from(is_new)];
      of[0] += u32::from(e.value > 0.0);
      of[1] += u32::from(e.skip > 0.0);
    } else if e.value >= COUNTS {
      listens += 1;
      new += u32::from(is_new);
    }
  }
  let success = |[heard, skipped]: [u32; 2]| {
    (f64::from(heard) + 5.0) / (f64::from(heard) + f64::from(skipped) + 10.0)
  };
  let appetite = (f64::from(new) + 0.27 * 30.0) / (f64::from(listens) + 30.0);
  let taken = (success(chained[1]) / success(chained[0])).clamp(0.5, 1.5);
  (appetite * taken).clamp(0.1, 0.65)
}
