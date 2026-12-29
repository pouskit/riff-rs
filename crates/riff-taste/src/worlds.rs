//! The groups of songs that are listened to together, the "worlds": communities of the graph of the known songs,
//! found by the Louvain method. Each takes of a list what it takes of the listening, on this device and at this
//! hour. World 0 holds what belongs to none.
//!
//! They are made once a day from the listens of the days before: whenever that happens in the day, and whether the
//! log is replayed at once or listen by listen, they are the same. Nothing here walks a hash map, so that they are
//! the same to the last bit.

use crate::card::{COUNTS, Entry, HALF, NONE, flag};
use crate::facts::WorldId;
use crate::same::{Info, Table};
use crate::score::At;
use crate::state::State;
use std::collections::BTreeMap;

pub(crate) const SUNDRY: WorldId = WorldId(0);
/// Sum of shared neighbours under which two songs are not linked.
const SHARED: f64 = 0.6;
const HUB: f64 = 0.5;
const PASS: f64 = 0.3;
const LINKS: usize = 40;
/// Listens of all devices lent to this one, and of this device lent to each hour.
const BORROWED: f64 = 5.0;
const BORROWED_HOUR: f64 = 8.0;
const SIGMA: f64 = 2.25;

/// For each node, those it is linked to and how much.
type Graph = Vec<Vec<(usize, f64)>>;

/// The listens of one world, summed forward.
struct Share {
  /// Part of all listens.
  all: f64,
  here: f64,
  /// Heard on this device, or on one that may be it.
  met: bool,
  /// Listens near each hour of the day.
  near: [f64; 24],
}

/// The world of each group of the table.
pub(crate) struct Worlds {
  of: Vec<WorldId>,
  /// The world each artist is most listened to in.
  artists: BTreeMap<u32, WorldId>,
  /// By world; empty before the first listen.
  shares: Vec<Share>,
  here: f64,
  near: [f64; 24],
  /// Day of the listener they were made on: its own listens are left to the next one.
  day: i64,
}

/// The lines of the log of the days before `day`.
fn lines(view: &State, day: i64) -> impl Iterator<Item = &Entry> {
  view.journal.iter_from(0).filter(move |e| e.day < day)
}

/// The groups that are heard, liked or in the library, in the order of their first id.
struct Nodes {
  groups: Vec<u32>,
  /// Node of each group of the table.
  of: Vec<Option<usize>>,
}

impl Nodes {
  fn new(table: &Table, view: &State, day: i64) -> Self {
    let mut heard = vec![false; table.groups.len()];
    for e in lines(view, day).filter(|e| e.value > 0.0) {
      let group = table.songs.get(e.song as usize).map(|s| s.group);
      if let Some(heard) = group.and_then(|g| heard.get_mut(g as usize)) {
        *heard = true;
      }
    }
    let mut groups: Vec<u32> = (0..)
      .zip(table.groups.iter().zip(&heard))
      .filter(|(_, (of, heard))| {
        !of.members.is_empty()
          && (**heard || of.liked.is_some() || members(table, of.members.iter()).any(|i| i.library))
      })
      .map(|(group, _)| group)
      .collect();
    let first = |group: u32| {
      let song = table.groups.get(group as usize)?.members.first()?;
      table.songs.get(*song as usize).map(|i| &i.id)
    };
    groups.sort_unstable_by(|&a, &b| first(a).cmp(&first(b)));
    let mut of = vec![None; table.groups.len()];
    for (node, &group) in groups.iter().enumerate() {
      if let Some(slot) = of.get_mut(group as usize) {
        *slot = Some(node);
      }
    }
    Self { groups, of }
  }

  fn find(&self, group: u32) -> Option<usize> {
    self.of.get(group as usize).copied().flatten()
  }

  fn of_song(&self, table: &Table, song: u32) -> Option<usize> {
    self.find(table.songs.get(song as usize)?.group)
  }

  fn members<'a>(&self, table: &'a Table, node: usize) -> impl Iterator<Item = &'a Info> {
    let group = self
      .groups
      .get(node)
      .and_then(|&g| table.groups.get(g as usize));
    members(table, group.into_iter().flat_map(|g| &g.members))
  }
}

fn members<'a, 'b>(
  table: &'a Table,
  songs: impl Iterator<Item = &'b u32>,
) -> impl Iterator<Item = &'a Info> {
  songs.filter_map(|&s| table.songs.get(s as usize))
}

/// Sums what is told twice of a node.
fn merge(links: &mut Vec<(usize, f64)>) {
  links.sort_by_key(|l| l.0);
  links.dedup_by(|next, kept| {
    let same = next.0 == kept.0;
    if same {
      kept.1 += next.1;
    }
    same
  });
}

/// Songs that follow each other in a session.
fn sessions(table: &Table, view: &State, nodes: &Nodes, day: i64) -> Graph {
  let mut before = BTreeMap::new();
  let mut pairs: BTreeMap<(usize, usize), f64> = BTreeMap::new();
  for e in lines(view, day) {
    if e.value < COUNTS || e.is(flag::SUMMED) || e.is(flag::ABSORBED) {
      continue;
    }
    let Some(node) = nodes.of_song(table, e.song) else {
      continue;
    };
    if let Some(last) = before.insert(e.session, node)
      && last != node
    {
      let pair = pairs.entry((last.min(node), last.max(node))).or_default();
      *pair = (*pair + PASS).min(1.0);
    }
  }
  let mut out = vec![Vec::new(); nodes.groups.len()];
  for ((a, b), weight) in pairs {
    out[a].push((b, weight));
    out[b].push((a, weight));
  }
  out
}

/// The songs of one artist or of one folder are linked through a node of their own, not two by two. Returns those
/// nodes as the songs they hold.
fn hubs(table: &Table, nodes: &Nodes) -> Vec<Vec<usize>> {
  let (mut artists, mut folders) = (BTreeMap::new(), BTreeMap::new());
  for (node, &group) in nodes.groups.iter().enumerate() {
    let artist = table.groups.get(group as usize).map_or(NONE, |g| g.artist);
    let folder = nodes.members(table, node).map(|i| i.folder).min();
    for (hubs, key) in [
      (&mut artists, artist),
      (&mut folders, folder.unwrap_or(NONE)),
    ] {
      if key != NONE {
        hubs.entry(key).or_insert_with(Vec::new).push(node);
      }
    }
  }
  // A folder that holds much of everything says nothing.
  let most = nodes.groups.len() / 7;
  folders.retain(|_, songs| songs.len() <= most);
  let mut out = Vec::new();
  for held in [artists, folders] {
    let mut held: Vec<Vec<usize>> = held.into_values().filter(|s| s.len() > 1).collect();
    // By first song: the number of an artist or folder depends on the order it was told in.
    held.sort_unstable();
    out.append(&mut held);
  }
  out
}

/// The graph of the songs, followed by the nodes of the artists and folders.
fn graph(table: &Table, view: &State, nodes: &Nodes, day: i64) -> Graph {
  let count = nodes.groups.len();
  // The groups each song lists, and the songs that list each group.
  let mut cites = Vec::with_capacity(count);
  let mut cited = vec![Vec::new(); table.groups.len()];
  for (node, &own) in nodes.groups.iter().enumerate() {
    let mut listed: Vec<u32> = nodes
      .members(table, node)
      .flat_map(Info::neighbours)
      .filter_map(|&n| table.songs.get(n as usize).map(|s| s.group))
      .filter(|&g| g != own)
      .collect();
    listed.sort_unstable();
    listed.dedup();
    for &group in &listed {
      if let Some(by) = cited.get_mut(group as usize) {
        by.push(node);
      }
    }
    cites.push(listed);
  }
  let mut links = sessions(table, view, nodes, day);
  let hubs = hubs(table, nodes);
  for (hub, songs) in (count..).zip(&hubs) {
    let weight = HUB / (1.0 + songs.len() as f64).ln();
    for &song in songs {
      links[song].push((hub, weight));
    }
  }
  // A neighbour that many songs list links none of them.
  let most = (count / 7).clamp(8, 60);
  let mut shared = vec![0.0; count];
  let mut touched = Vec::new();
  let mut graph: Graph = vec![Vec::new(); count + hubs.len()];
  let listed_by = |group: u32| cited.get(group as usize).map_or(&[][..], Vec::as_slice);
  for (a, (mut list, listed)) in links.into_iter().zip(&cites).enumerate() {
    for &group in listed {
      let by = listed_by(group);
      if by.len() < 2 || by.len() > most {
        continue;
      }
      let weight = 1.0 / (2.0 + by.len() as f64).ln();
      for &b in by.iter().filter(|&&b| b != a) {
        if shared[b] == 0.0 {
          touched.push(b);
        }
        shared[b] += weight;
      }
    }
    for b in touched.drain(..) {
      let weight = std::mem::take(&mut shared[b]);
      if weight >= SHARED {
        list.push((b, weight));
      }
    }
    // One for a page that cites the other, each way.
    list.extend(
      listed
        .iter()
        .filter_map(|&g| nodes.find(g))
        .map(|b| (b, 1.0)),
    );
    list.extend(listed_by(nodes.groups[a]).iter().map(|&b| (b, 1.0)));
    merge(&mut list);
    list.sort_unstable_by(|x, y| y.1.total_cmp(&x.1).then(x.0.cmp(&y.0)));
    list.truncate(LINKS);
    // A link stays when either end keeps it: among equal ones, the last songs would otherwise be left with none.
    for (b, weight) in list {
      graph[a].push((b, weight));
      graph[b].push((a, weight));
    }
  }
  for links in &mut graph {
    links.sort_by_key(|l| l.0);
    links.dedup_by_key(|l| l.0);
  }
  graph
}

/// One level of the Louvain method: each node goes to the community that gains most by it, the lowest of equal ones.
fn moves(graph: &Graph) -> Vec<usize> {
  let degree: Vec<f64> = graph.iter().map(|l| l.iter().map(|x| x.1).sum()).collect();
  let total = degree.iter().sum::<f64>().max(f64::MIN_POSITIVE);
  let mut community: Vec<usize> = (0..graph.len()).collect();
  let mut weight = degree.clone();
  let mut near = vec![0.0; graph.len()];
  let mut seen = Vec::new();
  for _ in 0..10 {
    let mut moved = false;
    for (i, links) in graph.iter().enumerate() {
      let own = community[i];
      weight[own] -= degree[i];
      for &(j, w) in links.iter().filter(|l| l.0 != i) {
        let c = community[j];
        if near[c] == 0.0 {
          seen.push(c);
        }
        near[c] += w;
      }
      seen.sort_unstable();
      let gain = |c: usize| near[c] - weight[c] * degree[i] / total;
      let (mut best, mut most) = (own, gain(own));
      for &c in &seen {
        if gain(c) > most + 1e-9 {
          (best, most) = (c, gain(c));
        }
      }
      for c in seen.drain(..) {
        near[c] = 0.0;
      }
      weight[best] += degree[i];
      community[i] = best;
      moved |= best != own;
    }
    if !moved {
      break;
    }
  }
  community
}

/// The community of each node: levels of moves, each community becoming one node of the next.
fn louvain(mut graph: Graph) -> Vec<usize> {
  let mut own: Vec<usize> = (0..graph.len()).collect();
  loop {
    let mut number = vec![None; graph.len()];
    let mut count = 0;
    let renamed: Vec<usize> = moves(&graph)
      .into_iter()
      .map(|c| {
        *number[c].get_or_insert_with(|| {
          count += 1;
          count - 1
        })
      })
      .collect();
    for node in &mut own {
      *node = renamed[*node];
    }
    if count == graph.len() {
      return own;
    }
    let mut folded = vec![Vec::new(); count];
    for (i, links) in graph.iter().enumerate() {
      folded[renamed[i]].extend(links.iter().map(|&(j, w)| (renamed[j], w)));
    }
    folded.iter_mut().for_each(merge);
    graph = folded;
  }
}

/// What a line of the log weighs in the shares: 1 for a song of three minutes and a half heard whole.
fn line_weight(table: &Table, e: &Entry) -> f64 {
  let seconds = table.songs.get(e.song as usize).and_then(|s| s.seconds);
  let length = f64::from(seconds.unwrap_or(210).min(600)) / 210.0;
  f64::from(e.value) * length * (e.t / HALF[1]).exp2()
}

/// What each node weighs in the shares, and the nodes of each world, the most listened first.
fn gather(table: &Table, view: &State, nodes: &Nodes, day: i64) -> (Vec<f64>, Vec<Vec<usize>>) {
  let graph = graph(table, view, nodes, day);
  let tied: Vec<bool> = graph.iter().map(|l| !l.is_empty()).collect();
  let mut communities: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
  // The nodes of artists and folders come after the songs, and are left out.
  let songs = louvain(graph)
    .into_iter()
    .zip(tied)
    .take(nodes.groups.len());
  for (node, (community, tied)) in songs.enumerate() {
    if tied {
      communities.entry(community).or_default().push(node);
    }
  }

  // Small groups that are mostly beats make one.
  let beats = |songs: &[usize]| {
    let told: Vec<bool> = songs
      .iter()
      .filter_map(|&n| nodes.members(table, n).find_map(|i| i.lyrics))
      .collect();
    songs.len() < 8 && told.iter().filter(|&&lyrics| !lyrics).count() * 2 > told.len()
  };
  let (small, mut worlds): (Vec<_>, Vec<_>) =
    communities.into_values().partition(|songs| beats(songs));
  let mut joined = small.concat();
  joined.sort_unstable();
  worlds.push(joined);

  let mut weight = vec![0.0; nodes.groups.len()];
  let mut days = vec![Vec::new(); nodes.groups.len()];
  for e in lines(view, day).filter(|e| e.value > 0.0) {
    if let Some(node) = nodes.of_song(table, e.song) {
      weight[node] += line_weight(table, e);
      if days[node].last() != Some(&e.day) {
        days[node].push(e.day);
      }
    }
  }
  // One evening, or a friend, make no world.
  worlds.retain(|songs| {
    let mut heard: Vec<i64> = songs.iter().flat_map(|&n| &days[n]).copied().collect();
    heard.sort_unstable();
    heard.dedup();
    let liked = |&n: &usize| {
      let group = table.groups.get(nodes.groups[n] as usize);
      group.is_some_and(|g| g.liked.is_some())
    };
    !songs.is_empty() && (heard.len() >= 3 || songs.iter().any(liked))
  });
  let mut ranked: Vec<(f64, Vec<usize>)> = worlds
    .into_iter()
    .map(|songs| (songs.iter().map(|&n| weight[n]).sum(), songs))
    .collect();
  ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
  let worlds = ranked.into_iter().map(|r| r.1).collect();
  (weight, worlds)
}

/// The world that weighs the most for each key, the most listened of equal ones.
fn heaviest(votes: BTreeMap<(u32, WorldId), f64>) -> BTreeMap<u32, WorldId> {
  let mut best: BTreeMap<u32, (WorldId, f64)> = BTreeMap::new();
  for ((key, world), weight) in votes {
    let held = best.entry(key).or_insert((world, weight));
    if weight > held.1 {
      *held = (world, weight);
    }
  }
  best.into_iter().map(|(key, held)| (key, held.0)).collect()
}

/// Places the songs outside the graph: in the world that cites them most, else in that of their artist.
fn place_others(
  table: &Table,
  nodes: &Nodes,
  weight: &[f64],
  of: &mut [WorldId],
) -> BTreeMap<u32, WorldId> {
  let mut cited = BTreeMap::new();
  let mut artists = BTreeMap::new();
  for (node, &group) in nodes.groups.iter().enumerate() {
    let world = of.get(group as usize).copied().unwrap_or(SUNDRY);
    if world == SUNDRY {
      continue;
    }
    for info in nodes.members(table, node) {
      for (rank, &n) in info.neighbours().iter().enumerate() {
        let Some(other) = table.songs.get(n as usize).map(|s| s.group) else {
          continue;
        };
        if nodes.find(other).is_none() {
          *cited.entry((other, world)).or_default() += 1.0 / (rank as f64 + 8.0);
        }
      }
    }
    let artist = table.groups.get(group as usize).map_or(NONE, |g| g.artist);
    if artist != NONE {
      *artists.entry((artist, world)).or_default() += weight[node];
    }
  }
  let (cited, artists) = (heaviest(cited), heaviest(artists));
  for ((group, world), held) in (0..).zip(of.iter_mut()).zip(&table.groups) {
    if nodes.find(group).is_none() {
      let found = cited.get(&group).or_else(|| artists.get(&held.artist));
      *world = found.copied().unwrap_or(SUNDRY);
    }
  }
  artists
}

/// The logarithm of a share against the one it comes from, 0 when either is empty.
fn ratio(share: f64, of: f64) -> f64 {
  if share > 0.0 && of > 0.0 {
    (share / of).ln().clamp(-3.0, 3.0)
  } else {
    0.0
  }
}

impl Worlds {
  /// Worlds from the pages and the listens, once everything is read.
  pub fn new(table: &Table, view: &State) -> Self {
    // The day of the latest listen that counts. The queue settles in order: the days before it are whole.
    let day = view.common.day;
    let nodes = Nodes::new(table, view, day);
    let (weight, worlds) = gather(table, view, &nodes, day);
    let mut of = vec![SUNDRY; table.groups.len()];
    for (number, songs) in (1..).zip(&worlds) {
      for &node in songs {
        if let Some(world) = of.get_mut(nodes.groups[node] as usize) {
          *world = WorldId(number);
        }
      }
    }
    let artists = place_others(table, &nodes, &weight, &mut of);

    let mut shares: Vec<Share> = (0..=worlds.len())
      .map(|_| Share {
        all: 0.0,
        here: 0.0,
        met: false,
        near: [0.0; 24],
      })
      .collect();
    let mut hours = vec![[0.0; 24]; shares.len()];
    for e in lines(view, day).filter(|e| e.value > 0.0) {
      let Some(group) = table.songs.get(e.song as usize).map(|s| s.group) else {
        continue;
      };
      let world = of.get(group as usize).map_or(0, |w| w.0 as usize);
      let (Some(share), Some(hours)) = (shares.get_mut(world), hours.get_mut(world)) else {
        continue;
      };
      let weight = line_weight(table, e);
      share.all += weight;
      if e.is(flag::HERE) && e.is(flag::KNOWN_KIND) {
        share.here += weight;
      }
      if e.is(flag::HERE) || !e.is(flag::KNOWN_KIND) {
        share.met = true;
        if e.is(flag::HOURLY) {
          hours[usize::from(e.hour % 24)] += weight;
        }
      }
    }

    let bell: [f64; 24] =
      std::array::from_fn(|d| (-0.5 * (d.min(24 - d) as f64 / SIGMA).powi(2)).exp());
    let total: f64 = shares.iter().map(|s| s.all).sum();
    let mut near = [0.0; 24];
    for (share, hours) in shares.iter_mut().zip(&hours) {
      share.near =
        std::array::from_fn(|hour| (0..24).map(|i| hours[i] * bell[(i + 24 - hour) % 24]).sum());
      for (sum, one) in near.iter_mut().zip(share.near) {
        *sum += one;
      }
      share.all /= total.max(f64::MIN_POSITIVE);
    }
    let here = shares.iter().map(|s| s.here).sum();
    // Without a listen there is nothing to share out.
    if total <= 0.0 {
      shares.clear();
    }
    Self {
      of,
      artists,
      shares,
      here,
      near,
      day,
    }
  }

  /// Makes them again once a listen counts `days` after the day they were made on. Until then, a song that came
  /// since takes the world of its artist.
  pub fn renew(&mut self, table: &Table, view: &State, days: i64) {
    if view.common.day.saturating_sub(self.day) >= days {
      *self = Self::new(table, view);
    }
    for group in table.groups.iter().skip(self.of.len()) {
      let world = self.artists.get(&group.artist).copied();
      self.of.push(world.unwrap_or(SUNDRY));
    }
  }

  /// A group that came after the worlds were made may be in none.
  pub fn of(&self, group: u32) -> WorldId {
    self.of.get(group as usize).copied().unwrap_or(SUNDRY)
  }

  /// [`Worlds::of`], and for a group that came after the worlds were made, the world of its artist.
  pub fn of_new(&self, group: u32, artist: u32) -> WorldId {
    let held = self
      .of
      .get(group as usize)
      .or_else(|| self.artists.get(&artist));
    held.copied().unwrap_or(SUNDRY)
  }

  /// What a world takes of this device at this hour, 0 for what belongs to none.
  pub fn share(&self, world: WorldId, at: &At) -> f64 {
    let parts = self.parts(world, at).filter(|_| world != SUNDRY);
    let Some(([_, _, now], share)) = parts.zip(self.shares.get(world.0 as usize)) else {
      return 0.0;
    };
    // What is lent by other devices does not count for a world never heard here, once this one has said more than
    // is lent to it.
    let unmet = !share.met && self.here * at.decay[1] >= BORROWED;
    if unmet { 0.0 } else { now }
  }

  /// Share of a world in all listens, on this device, and on this device at this hour.
  fn parts(&self, world: WorldId, at: &At) -> Option<[f64; 3]> {
    let share = self.shares.get(world.0 as usize)?;
    let decay = at.decay[1];
    let hour = usize::from(at.hour() % 24);
    let device = (share.here * decay + BORROWED * share.all) / (self.here * decay + BORROWED);
    let now = (share.near[hour] * decay + BORROWED_HOUR * device)
      / (self.near[hour] * decay + BORROWED_HOUR);
    Some([share.all, device, now])
  }

  /// The worlds but the sundry one, the one that takes the most of the listening on this device first.
  pub fn ranked(&self, at: &At) -> Vec<WorldId> {
    let mut worlds: Vec<(f64, WorldId)> = (1..)
      .take(self.shares.len().saturating_sub(1))
      .filter_map(|number| {
        let [_, device, _] = self.parts(WorldId(number), at)?;
        Some((device, WorldId(number)))
      })
      .collect();
    worlds.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    worlds.into_iter().map(|world| world.1).collect()
  }

  /// Signals of the share of its world on this device and at this hour, and of being that of the current song.
  pub fn signals(&self, group: u32, current: Option<u32>, _view: &State, at: &At) -> [f64; 3] {
    let world = self.of(group);
    match self.parts(world, at) {
      Some([all, device, now]) if world != SUNDRY && all > 0.0 => [
        ratio(device, all),
        ratio(now, device),
        f64::from(u8::from(current.is_some_and(|c| self.of(c) == world))),
      ],
      _ => [0.0; 3],
    }
  }

  /// Places a world may take in a list: half as much again as its share at this hour, and one. What belongs to none
  /// has no cap: it is no genre, and holds the songs discovered these last days, which are often played again.
  pub fn cap(&self, world: WorldId, places: usize, current: Option<u32>, at: &At) -> usize {
    if world == SUNDRY || current.is_some_and(|c| self.of(c) == world) {
      return usize::MAX;
    }
    let Some(([_, _, now], share)) = self.parts(world, at).zip(self.shares.get(world.0 as usize))
    else {
      return usize::MAX;
    };
    // What is lent by other devices does not count for a world never heard here, once this one has said more than
    // is lent to it.
    let unmet = !share.met && self.here * at.decay[1] >= BORROWED;
    let now = if unmet { 0.0 } else { now };
    ((1.5 * now * places as f64).ceil() as usize).saturating_add(1)
  }
}
