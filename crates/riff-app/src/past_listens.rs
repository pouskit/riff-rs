//! Listens of elsewhere, from a Google Takeout, a Spotify history, a Last.fm account or the history of a YouTube
//! Music account: turned into rows of the listening log, off the UI thread. No request: a title is looked up in the
//! library only.

use crate::clock::Clock;
use crate::listen_log::{ListenLog, MAX_KEY, MAX_TEXT, SongInfo, cut};
use crate::user_data::{Track, UserData};
use riff_core::discovery::base_track_key;
use riff_core::import_files::{Played, PlayedEnd, PlayedOn};
use riff_core::services::lastfm::Scrobble;
use riff_core::services::takeout::Listened;
use riff_taste::{Device, DeviceId, DeviceKind, End, Listen, Origin, SongId, Source};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Devices that are not this computer: one number each, so that a second import lands on the same rows.
const PHONE: u64 = 0x7061_7374_0000_0001;
const OTHER: u64 = 0x7061_7374_0000_0002;
const UNKNOWN: u64 = 0x7061_7374_0000_0003;
/// Seconds heard for a listen to count in the statistics.
const COUNTED_MS: u64 = 30_000;

/// The answer to "Where did you mostly listen?", for the files that do not tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mostly {
  Computer,
  Phone,
  Both,
}

impl Mostly {
  const fn device(self) -> DeviceKind {
    match self {
      Self::Computer => DeviceKind::Computer,
      Self::Phone => DeviceKind::Phone,
      Self::Both => DeviceKind::Unknown,
    }
  }
}

/// What an import brings.
#[derive(Debug, Clone, PartialEq)]
pub enum Past {
  Takeout {
    /// The songs YouTube Music named.
    tracks: Vec<Track>,
    listened: Arc<Vec<Listened>>,
    mostly: Mostly,
    /// Where the songs not named may be known already.
    library: Vec<Track>,
  },
  Spotify {
    played: Arc<Vec<Played>>,
    mostly: Mostly,
    library: Vec<Track>,
  },
  Lastfm {
    scrobbles: Arc<Vec<Scrobble>>,
    library: Vec<Track>,
  },
  /// Songs of the history of the account, each with the date Riff guessed for it, in ms.
  Youtube { plays: Arc<Vec<(Track, i64)>> },
}

impl Past {
  #[must_use]
  pub const fn source(&self) -> Source {
    match self {
      Self::Takeout { .. } => Source::Takeout,
      Self::Spotify { .. } => Source::Spotify,
      Self::Lastfm { .. } => Source::Lastfm,
      Self::Youtube { .. } => Source::Youtube,
    }
  }
}

#[derive(Debug, Default)]
pub struct Translated {
  pub rows: Vec<(Listen, SongInfo)>,
  /// Spotify titles for the history and the statistics, with their listens of 30 s and more.
  pub tracks: Vec<Track>,
  pub listened: Vec<Listened>,
}

/// Every track of the library, the likes first.
#[must_use]
pub fn library_of(data: &UserData) -> Vec<Track> {
  data
    .favorites
    .iter()
    .chain(data.playlists.iter().flat_map(|list| &list.tracks))
    .chain(&data.local_files)
    .chain(&data.history)
    .cloned()
    .collect()
}

/// What makes two titles the same when their ids differ: the artist and the base title.
#[must_use]
pub fn name_key(artist: &str, title: &str) -> String {
  let key = base_track_key(artist, title);
  // A title or artist of signs only would leave nothing to tell it by.
  if key.starts_with("::") || key.ends_with("::") {
    exact_key(artist, title)
  } else {
    key
  }
}

fn exact_key(artist: &str, title: &str) -> String {
  format!(
    "{}\n{}",
    artist.trim().to_lowercase(),
    title.trim().to_lowercase()
  )
}

fn text(value: Option<&String>) -> &str {
  value.map_or("", String::as_str)
}

/// Id of the log for `track`.
fn song_id(track: &Track, platform: &str) -> SongId {
  SongId::new(&cut(&track.canonical_id(platform), MAX_KEY))
}

fn seconds_of(track: &Track) -> Option<u32> {
  track
    .duration
    .filter(|seconds| *seconds >= 1.0)
    .map(|seconds| seconds.round() as u32)
}

/// What the import knows of one listen, beside its song.
struct Past1 {
  kind: DeviceKind,
  start_ms: i64,
  heard: Option<u32>,
  /// Set by the extended Spotify history only: it tells its rows from those of the account data.
  lasted: Option<u32>,
  end: Option<End>,
  picked: bool,
}

struct Maker<'a> {
  clock: Clock,
  source: Source,
  /// Number of this computer.
  device: u64,
  known: &'a ListenLog,
}

impl Maker<'_> {
  fn listen(&self, song: SongId, of: &Past1) -> Listen {
    let id = match of.kind {
      DeviceKind::Computer => self.device,
      DeviceKind::Phone => PHONE,
      DeviceKind::Other => OTHER,
      DeviceKind::Unknown => UNKNOWN,
    };
    Listen {
      song,
      device: Device {
        id: DeviceId(id),
        kind: of.kind,
      },
      source: self.source,
      start: self.clock.moment_at(of.start_ms),
      estimated: false,
      lasted: of.lasted,
      heard: of.heard,
      idle_start: None,
      idle_end: None,
      muted: false,
      end: of.end,
      origin: Origin::Import,
      picked: of.picked,
      kept: false,
    }
  }

  /// What the table of songs will hold: what the log says already stays, else `track`.
  fn info(&self, id: &SongId, track: &Track, seconds: Option<u32>) -> SongInfo {
    let held = self.known.song(id).filter(|held| !held.title.is_empty());
    SongInfo {
      title: held.map_or_else(
        || cut(text(track.title.as_ref()), MAX_TEXT),
        |held| held.title.clone(),
      ),
      artist: held.map_or_else(
        || cut(text(track.artist.as_ref()), MAX_TEXT),
        |held| held.artist.clone(),
      ),
      seconds: held
        .and_then(|held| held.seconds)
        .or_else(|| seconds_of(track))
        .or(seconds),
    }
  }
}

/// `device`: the number of this computer. `known`: the log in memory.
#[must_use]
pub fn translate(
  past: &Past,
  known: &ListenLog,
  clock: Clock,
  platform: &str,
  device: u64,
) -> Translated {
  let maker = Maker {
    clock,
    source: past.source(),
    device,
    known,
  };
  match past {
    Past::Takeout {
      tracks,
      listened,
      mostly,
      library,
    } => takeout(&maker, tracks, listened, *mostly, library, platform),
    Past::Spotify {
      played,
      mostly,
      library,
    } => spotify(&maker, played, *mostly, library, platform),
    Past::Lastfm { scrobbles, library } => lastfm(&maker, scrobbles, library, platform),
    Past::Youtube { plays } => youtube(&maker, plays, platform),
  }
}

/// Heard on another device, at a time nobody knows: YouTube does not see what Riff plays.
fn youtube(maker: &Maker, plays: &[(Track, i64)], platform: &str) -> Translated {
  let rows = plays
    .iter()
    .map(|(track, at)| {
      let id = song_id(track, platform);
      let mut info = maker.info(&id, track, None);
      // What the parser writes for a length YouTube did not give.
      if info.seconds == Some(180) {
        info.seconds = maker.known.song(&id).and_then(|held| held.seconds);
      }
      let of = Past1 {
        kind: DeviceKind::Other,
        start_ms: *at,
        heard: None,
        lasted: None,
        end: None,
        picked: false,
      };
      let mut listen = maker.listen(id, &of);
      listen.estimated = true;
      (listen, info)
    })
    .collect();
  Translated {
    rows,
    ..Translated::default()
  }
}

/// A scrobble says when a song started, and nothing of how it was heard. The statistics do not take them.
fn lastfm(maker: &Maker, scrobbles: &[Scrobble], library: &[Track], platform: &str) -> Translated {
  let library = Library::new(library);
  // Each title is looked up once.
  let mut known: HashMap<String, (SongId, SongInfo)> = HashMap::new();
  let rows = scrobbles
    .iter()
    .map(|scrobble| {
      let (id, info) = known
        .entry(exact_key(&scrobble.artist, &scrobble.title))
        .or_insert_with(|| {
          let found = library.find(&scrobble.artist, &scrobble.title);
          let track = found.map_or_else(
            || Track {
              title: Some(scrobble.title.clone()),
              artist: Some(scrobble.artist.clone()),
              ..Track::default()
            },
            Clone::clone,
          );
          let id = song_id(&track, platform);
          let info = maker.info(&id, &track, None);
          (id, info)
        });
      let of = Past1 {
        kind: DeviceKind::Unknown,
        start_ms: scrobble.at.saturating_mul(1000),
        heard: None,
        lasted: None,
        end: None,
        picked: false,
      };
      (maker.listen(id.clone(), &of), info.clone())
    })
    .collect();
  Translated {
    rows,
    ..Translated::default()
  }
}

fn takeout(
  maker: &Maker,
  tracks: &[Track],
  listened: &[Listened],
  mostly: Mostly,
  library: &[Track],
  platform: &str,
) -> Translated {
  // By video id: the answer of YouTube Music over the library.
  let mut names: HashMap<&str, &Track> = HashMap::new();
  for track in tracks.iter().chain(library) {
    if let Some(id) = track.id.as_deref()
      && !text(track.title.as_ref()).is_empty()
    {
      names.entry(id).or_insert(track);
    }
  }
  let mut out = Translated::default();
  for song in listened {
    let asked = Track {
      id: Some(song.id.clone()),
      platform: Some("youtube".to_string()),
      ..Track::default()
    };
    let (id, info) = if let Some(track) = names.get(song.id.as_str()) {
      let id = song_id(track, platform);
      let info = maker.info(&id, track, None);
      (id, info)
    } else {
      let id = song_id(&asked, platform);
      match maker.known.song(&id).filter(|held| !held.title.is_empty()) {
        Some(held) => (id, held.clone()),
        // Nobody knows it, a removed video most often: it never enters the log.
        None => continue,
      }
    };
    out.rows.extend(song.times.iter().map(|&at| {
      let of = Past1 {
        kind: mostly.device(),
        start_ms: at,
        heard: None,
        lasted: None,
        end: None,
        picked: false,
      };
      (maker.listen(id.clone(), &of), info.clone())
    }));
  }
  out
}

/// The tracks of the library by their name, then by their work.
struct Library<'a> {
  exact: HashMap<String, &'a Track>,
  works: HashMap<String, &'a Track>,
}

impl<'a> Library<'a> {
  fn new(tracks: &'a [Track]) -> Self {
    let (mut exact, mut works) = (HashMap::new(), HashMap::new());
    for track in tracks {
      let (artist, title) = (text(track.artist.as_ref()), text(track.title.as_ref()));
      if artist.is_empty() || title.is_empty() {
        continue;
      }
      exact.entry(exact_key(artist, title)).or_insert(track);
      works.entry(name_key(artist, title)).or_insert(track);
    }
    Self { exact, works }
  }

  fn find(&self, artist: &str, title: &str) -> Option<&'a Track> {
    self
      .exact
      .get(&exact_key(artist, title))
      .or_else(|| self.works.get(&name_key(artist, title)))
      .copied()
  }
}

/// The length of a title: its longest listen to the end; without the extended history, the time listened seen
/// most often, twice at least.
fn length(listens: &[&Played]) -> Option<u32> {
  let seconds = |played: &Played| u32::try_from((played.played_ms + 500) / 1000).unwrap_or(0);
  let finished = listens
    .iter()
    .filter(|played| played.end == Some(PlayedEnd::Finished))
    .map(|played| seconds(played))
    .max();
  finished
    .or_else(|| {
      let mut seen: HashMap<u32, u32> = HashMap::new();
      for played in listens.iter().filter(|played| !played.full) {
        *seen.entry(seconds(played)).or_default() += 1;
      }
      seen
        .into_iter()
        .filter(|&(_, times)| times >= 2)
        .max_by_key(|&(seconds, times)| (times, seconds))
        .map(|(seconds, _)| seconds)
    })
    .filter(|&seconds| seconds > 0)
}

fn spotify(
  maker: &Maker,
  played: &[Played],
  mostly: Mostly,
  library: &[Track],
  platform: &str,
) -> Translated {
  let library = Library::new(library);
  // The titles of the file, in its order.
  let mut at: HashMap<String, usize> = HashMap::new();
  let mut titles: Vec<Vec<&Played>> = Vec::new();
  for listen in played {
    let title = *at
      .entry(exact_key(&listen.artist, &listen.title))
      .or_insert_with(|| {
        titles.push(Vec::new());
        titles.len() - 1
      });
    titles[title].push(listen);
  }
  let mut out = Translated::default();
  // Two titles of the file can be one track of the library.
  let mut counted: HashMap<SongId, usize> = HashMap::new();
  let mut found = HashSet::new();
  for listens in titles {
    let Some(first) = listens.first() else {
      continue;
    };
    let track = library.find(&first.artist, &first.title).map_or_else(
      || Track {
        title: Some(first.title.clone()),
        artist: Some(first.artist.clone()),
        ..Track::default()
      },
      Clone::clone,
    );
    let id = song_id(&track, platform);
    let info = maker.info(&id, &track, length(&listens));
    for played in listens {
      let start_ms = played.end_ms - i64::try_from(played.played_ms).unwrap_or(0);
      let heard = u32::try_from((played.played_ms + 500) / 1000).ok();
      let kind = match played.device {
        Some(PlayedOn::Computer) => DeviceKind::Computer,
        Some(PlayedOn::Phone) => DeviceKind::Phone,
        Some(PlayedOn::Other) => DeviceKind::Other,
        None if played.full => DeviceKind::Unknown,
        None => mostly.device(),
      };
      let of = Past1 {
        kind,
        start_ms,
        heard,
        lasted: heard.filter(|_| played.full),
        end: played.end.map(|end| match end {
          PlayedEnd::Finished => End::Ended,
          PlayedEnd::Next => End::Next,
          PlayedEnd::Other => End::Other,
          PlayedEnd::Error => End::Error,
          PlayedEnd::Stop => End::Stop,
        }),
        picked: played.picked,
      };
      out.rows.push((maker.listen(id.clone(), &of), info.clone()));
      if played.played_ms < COUNTED_MS || !found.insert((id.clone(), start_ms)) {
        continue;
      }
      let index = *counted.entry(id.clone()).or_insert_with(|| {
        out.tracks.push(track.clone());
        out.listened.push(Listened {
          id: track.canonical_id(platform),
          plays: 0,
          first: start_ms,
          last: start_ms,
          times: Vec::new(),
        });
        out.listened.len() - 1
      });
      let title = &mut out.listened[index];
      title.plays += 1;
      title.first = title.first.min(start_ms);
      title.last = title.last.max(start_ms);
    }
  }
  out
}

#[cfg(test)]
#[path = "past_listens_tests.rs"]
mod tests;
