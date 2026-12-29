//! The table of the songs, and which of its entries are one song: audio, clip, remaster and local file of a title.

use crate::card::NONE;
use crate::song::{Page, Song, SongId, Video};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;

const VERSIONS: [&str; 11] = [
  "remix",
  "slowed",
  "nightcore",
  "live",
  "acoustic",
  "instrumental",
  "cover",
  "karaoke",
  "edit",
  "reverb",
  "8d",
];
const EDITIONS: [&str; 6] = [
  "remaster",
  "remastered",
  "single version",
  "album version",
  "mono",
  "stereo",
];

fn words(text: &str) -> impl Iterator<Item = &str> + Clone {
  text
    .split(|c: char| !c.is_alphanumeric())
    .filter(|w| !w.is_empty())
}

fn follows(text: &str, first: &str, then: &str) -> bool {
  words(text).zip(words(text).skip(1)).any(|(a, b)| {
    a == first
      && b
        .strip_prefix(then)
        .is_some_and(|s| s.is_empty() || s == "s")
  })
}

fn is_version(text: &str) -> bool {
  words(text).any(|w| VERSIONS.contains(&w)) || follows(text, "sped", "up")
}

/// A part after " - " that only names the pressing.
fn is_edition(part: &str) -> bool {
  let kept: Vec<&str> = words(part)
    .filter(|w| w.len() != 4 || !w.bytes().all(|b| b.is_ascii_digit()))
    .collect();
  EDITIONS.contains(&kept.join(" ").as_str())
}

/// One part of a title: its brackets stay only when they name a version, and the guests go.
fn bare(part: &str, out: &mut String) {
  let (mut outside, mut inside, mut versions) = (String::new(), String::new(), String::new());
  let mut depth = 0_u32;
  for c in part.chars() {
    match c {
      '(' | '[' => depth = depth.saturating_add(1),
      ')' | ']' if depth > 0 => {
        depth -= 1;
        if depth == 0 {
          if is_version(&inside) {
            versions.push(' ');
            versions.push_str(&inside);
          }
          inside.clear();
        }
      }
      _ if depth > 0 => inside.push(c),
      _ => outside.push(c),
    }
  }
  // A bracket never closed is part of the title.
  outside.push(' ');
  outside.push_str(&inside);
  let title = outside
    .split_whitespace()
    .take_while(|w| *w != "feat." && *w != "ft.");
  for word in title.chain(versions.split_whitespace()) {
    out.push(' ');
    out.push_str(word);
  }
}

/// The title as it is compared: lower case, without punctuation, pressing or guests.
fn title_key(title: &str, artist: &str) -> String {
  let title = title.to_lowercase();
  let title = title
    .strip_prefix(artist)
    .and_then(|rest| rest.strip_prefix(" - "))
    .unwrap_or(&title);
  let mut plain = String::new();
  for (i, part) in title.split(" - ").enumerate() {
    if i == 0 || !is_edition(part) {
      bare(part, &mut plain);
    }
  }
  plain.retain(|c| c != '\'' && c != '’');
  words(&plain).collect::<Vec<_>>().join(" ")
}

fn is_christmas(title: &str) -> bool {
  let title = title.to_lowercase();
  words(&title).any(|w| {
    matches!(
      w,
      "noël" | "noëls" | "noel" | "christmas" | "xmas" | "navidad" | "natale"
    ) || w.starts_with("weihnacht")
  }) || follows(&title, "jingle", "bell")
    || follows(&title, "santa", "claus")
}

/// An artist, or none when nothing names one.
fn name_of(song: &Song) -> Option<String> {
  let name = song.artists.first().unwrap_or(&song.artist);
  let name = name.trim().to_lowercase();
  (!name.is_empty()).then_some(name)
}

#[derive(Clone)]
pub(crate) struct Info {
  pub id: SongId,
  pub titled: bool,
  pub artist: u32,
  key: Option<(u32, String)>,
  pub seconds: Option<u32>,
  pub upload: bool,
  christmas_title: bool,
  pub gone: bool,
  /// Rank among the likes, the most recent first.
  pub liked: Option<u32>,
  pub refused: bool,
  refused_artist: bool,
  pub covered: bool,
  pub library: bool,
  pub folder: u32,
  /// Its page has lyrics, when told.
  pub lyrics: Option<bool>,
  page: Option<(i64, Vec<u32>)>,
  /// The entry that stands for the song: all its versions point to it.
  pub group: u32,
}

impl Info {
  pub fn neighbours(&self) -> &[u32] {
    self.page.as_ref().map_or(&[], |p| &p.1)
  }
}

#[derive(Default)]
pub(crate) struct Group {
  /// By id; empty for an entry that stands for nothing.
  pub members: Vec<u32>,
  pub artist: u32,
  pub liked: Option<u32>,
  pub refused: bool,
  pub christmas: bool,
}

#[derive(Default)]
pub(crate) struct Table {
  pub songs: Vec<Info>,
  pub groups: Vec<Group>,
  index: HashMap<SongId, u32>,
  artists: HashMap<String, u32>,
  folders: HashMap<String, u32>,
  keys: BTreeMap<(u32, String), Vec<u32>>,
  refused_artists: BTreeSet<String>,
}

impl Table {
  pub fn new(refused_artists: &[String]) -> Self {
    Self {
      refused_artists: refused_artists
        .iter()
        .map(|a| a.trim().to_lowercase())
        .collect(),
      ..Self::default()
    }
  }

  pub fn find(&self, id: &SongId) -> Option<u32> {
    self.index.get(id).copied()
  }

  pub fn artist_count(&self) -> usize {
    self.artists.len()
  }

  /// The entry of an id, made when it is new: a song nothing is known of yet.
  pub fn intern(&mut self, id: &SongId) -> u32 {
    if let Some(&song) = self.index.get(id) {
      return song;
    }
    let song = u32::try_from(self.songs.len()).unwrap_or(NONE);
    self.index.insert(id.clone(), song);
    self.songs.push(Info {
      id: id.clone(),
      titled: false,
      artist: NONE,
      key: None,
      seconds: None,
      upload: false,
      christmas_title: false,
      gone: false,
      liked: None,
      refused: false,
      refused_artist: false,
      covered: false,
      library: false,
      folder: NONE,
      lyrics: None,
      page: None,
      group: song,
    });
    self.groups.push(Group {
      members: vec![song],
      artist: NONE,
      ..Group::default()
    });
    song
  }

  pub fn folder(&mut self, name: &str) -> u32 {
    let next = u32::try_from(self.folders.len()).unwrap_or(NONE);
    *self.folders.entry(name.to_string()).or_insert(next)
  }

  pub fn group_of(&self, id: &SongId) -> Option<u32> {
    let song = self.find(id)?;
    self.songs.get(song as usize).map(|s| s.group)
  }

  /// The entries that share the title of `song`.
  pub fn bucket(&self, song: u32) -> Vec<u32> {
    self
      .songs
      .get(song as usize)
      .and_then(|s| s.key.as_ref())
      .and_then(|key| self.keys.get(key))
      .cloned()
      .unwrap_or_default()
  }

  /// Sums up again the groups whose page lists `song`, after its title is told.
  pub fn season(&mut self, song: u32) {
    if !self
      .songs
      .get(song as usize)
      .is_some_and(|s| s.christmas_title)
    {
      return;
    }
    let citing: Vec<u32> = self
      .songs
      .iter()
      .filter(|s| s.neighbours().contains(&song))
      .map(|s| s.group)
      .collect();
    for group in citing {
      self.sum_up(group as usize);
    }
  }

  /// What is told of a song. The groups are left as they were: [`Table::join`] follows.
  pub fn describe(&mut self, song: &Song) -> u32 {
    let at = self.intern(&song.id);
    let name = name_of(song);
    let artist = name.as_ref().map_or(NONE, |name| {
      let next = u32::try_from(self.artists.len()).unwrap_or(NONE);
      *self.artists.entry(name.clone()).or_insert(next)
    });
    let key = name.and_then(|name| {
      let title = title_key(&song.title, &name);
      (!title.is_empty()).then_some((artist, title))
    });
    let refused_artist = !self.refused_artists.is_empty()
      && song
        .artists
        .iter()
        .chain([&song.artist])
        .any(|a| self.refused_artists.contains(&a.trim().to_lowercase()));
    let Some(info) = self.songs.get_mut(at as usize) else {
      return at;
    };
    if let Some(old) = info.key.take()
      && let Some(others) = self.keys.get_mut(&old)
    {
      others.retain(|&s| s != at);
    }
    if let Some(key) = &key {
      self.keys.entry(key.clone()).or_default().push(at);
    }
    info.titled = !song.title.trim().is_empty();
    info.artist = artist;
    info.key = key;
    info.seconds = song.seconds.filter(|&s| s > 0);
    info.upload = song.video == Some(Video::Upload);
    info.christmas_title = is_christmas(&song.title);
    info.lyrics = song.lyrics;
    info.refused_artist = refused_artist;
    at
  }

  pub fn open(&mut self, page: &Page) -> u32 {
    let source = self.intern(page.song());
    let neighbours: Vec<u32> = page.neighbours().iter().map(|n| self.intern(n)).collect();
    if let Some(info) = self.songs.get_mut(source as usize)
      && info.page.as_ref().is_none_or(|p| p.0 <= page.at_ms())
    {
      info.page = Some((page.at_ms(), neighbours));
    }
    source
  }

  /// Groups every song, once all of them are described.
  pub fn join_all(&mut self) {
    let buckets: Vec<Vec<u32>> = self.keys.values().cloned().collect();
    for songs in &buckets {
      self.cluster(songs);
    }
    for group in 0..self.groups.len() {
      self.sum_up(group);
    }
  }

  /// Groups again the songs that share the title of `song`. Returns those whose group may have changed.
  pub fn join(&mut self, song: u32) -> Vec<u32> {
    let mut songs = self.bucket(song);
    songs.push(song);
    songs.sort_unstable();
    songs.dedup();
    self.cluster(&songs);
    for &s in &songs {
      self.sum_up(s as usize);
    }
    songs
  }

  /// Songs of one title and artist: those within fifteen seconds of the shortest of a group are one.
  fn cluster(&mut self, songs: &[u32]) {
    for &s in songs {
      if let Some(group) = self.groups.get_mut(s as usize) {
        group.members.clear();
      }
    }
    let info = |s: u32| self.songs.get(s as usize);
    let mut sorted: Vec<(u32, &SongId, u32)> = songs
      .iter()
      .filter_map(|&s| {
        let i = info(s)?;
        Some((i.seconds.unwrap_or(0), &i.id, s))
      })
      .collect();
    sorted.sort_unstable();
    let mut group_of: BTreeMap<u32, u32> = songs.iter().map(|&s| (s, s)).collect();
    // Leader of each group, and its shortest length.
    let mut groups: Vec<(u32, u32)> = Vec::new();
    let present = |s: u32| info(s).is_some_and(|i| !i.gone);
    for &(seconds, _, s) in &sorted {
      if seconds == 0 || !present(s) {
        continue;
      }
      match groups.last() {
        Some(&(leader, shortest)) if seconds - shortest <= 15 => {
          group_of.insert(s, leader);
        }
        _ => groups.push((s, seconds)),
      }
    }
    // A file that is gone follows the only file of the library that can be it.
    for &(seconds, _, s) in &sorted {
      if seconds == 0 || present(s) {
        continue;
      }
      let mut moved = sorted.iter().filter(|&&(other, _, o)| {
        other.abs_diff(seconds) <= 2 && info(o).is_some_and(|i| i.library && !i.gone)
      });
      let leader = match (moved.next(), moved.next()) {
        (Some(&(_, _, only)), None) => group_of.get(&only).copied(),
        (None, _) => groups
          .iter()
          .find(|&&(_, shortest)| seconds >= shortest && seconds - shortest <= 15)
          .map(|g| g.0),
        _ => None,
      };
      if let Some(leader) = leader {
        group_of.insert(s, leader);
      }
    }
    for (s, leader) in group_of {
      if let Some(info) = self.songs.get_mut(s as usize) {
        info.group = leader;
      }
      if let Some(group) = self.groups.get_mut(leader as usize) {
        group.members.push(s);
      }
    }
  }

  /// What the versions of a group share.
  pub fn sum_up(&mut self, group: usize) {
    let Some(mut members) = self
      .groups
      .get_mut(group)
      .map(|g| std::mem::take(&mut g.members))
    else {
      return;
    };
    members.sort_unstable_by(|&a, &b| {
      let id = |s: u32| self.songs.get(s as usize).map(|i| &i.id);
      id(a).cmp(&id(b))
    });
    let of = || members.iter().filter_map(|&s| self.songs.get(s as usize));
    let christmas = of().any(|i| {
      let listed = i
        .neighbours()
        .iter()
        .filter(|&&n| {
          self
            .songs
            .get(n as usize)
            .is_some_and(|n| n.christmas_title)
        })
        .count();
      i.christmas_title || listed >= 10
    });
    let summed = Group {
      artist: of().map(|i| i.artist).find(|&a| a != NONE).unwrap_or(NONE),
      liked: of().filter_map(|i| i.liked).min(),
      refused: of().any(|i| i.refused || i.refused_artist),
      christmas,
      members,
    };
    if let Some(slot) = self.groups.get_mut(group) {
      *slot = summed;
    }
  }
}
