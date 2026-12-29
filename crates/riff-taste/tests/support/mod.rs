//! A listener built by hand: songs, listens, and the engine that learns them.

use riff_taste::{
  Device, DeviceId, DeviceKind, End, Engine, Facts, Listen, Moment, Now, Origin, Owned, Page, Song,
  SongId, Source, Total, Usage, Weights,
};

pub const HOUR: i64 = 3_600_000;
pub const DAY: i64 = 24 * HOUR;
/// Monday 2026-06-01 at midnight, the clock of the listener being UTC.
pub const TODAY: i64 = 1_780_272_000_000;
pub const HERE: Device = Device {
  id: DeviceId(1),
  kind: DeviceKind::Computer,
};

/// `hour` o'clock, `days` days before today.
pub fn at(days: i64, hour: f64) -> Moment {
  Moment {
    ms: TODAY - days * DAY + (hour * HOUR as f64) as i64,
    offset_minutes: 0,
  }
}

pub fn id(text: &str) -> SongId {
  SongId::new(text)
}

pub fn song(key: &str, title: &str, artist: &str, seconds: u32) -> Song {
  Song {
    id: id(key),
    title: title.into(),
    artist: artist.into(),
    artists: vec![artist.into()],
    album: None,
    seconds: Some(seconds),
    year: None,
    video: None,
    lyrics: None,
  }
}

/// A click on a song of 200 s, heard to its end by someone at the keyboard.
pub fn listen(key: &str, start: Moment) -> Listen {
  Listen {
    song: id(key),
    device: HERE,
    source: Source::Riff,
    start,
    estimated: false,
    lasted: Some(200),
    heard: Some(200),
    idle_start: Some(0),
    idle_end: Some(0),
    muted: false,
    end: Some(End::Ended),
    origin: Origin::List,
    picked: true,
    kept: false,
  }
}

#[derive(Clone, Default)]
pub struct World {
  pub songs: Vec<Song>,
  pub listens: Vec<Listen>,
  pub totals: Vec<Total>,
  pub pages: Vec<Page>,
  pub liked: Vec<SongId>,
  pub library: Vec<Owned>,
  pub gone: Vec<SongId>,
  pub refused: Vec<SongId>,
  pub refused_artists: Vec<String>,
  pub covers: Vec<SongId>,
}

impl World {
  /// A song of 200 s with a title and an artist of its own.
  pub fn add(&mut self, key: &str) {
    self.songs.push(song(
      key,
      &format!("Title {key}"),
      &format!("Artist {key}"),
      200,
    ));
  }

  pub fn play(&mut self, key: &str, start: Moment) {
    self.listens.push(listen(key, start));
  }

  pub fn facts(&self, now: Moment) -> Facts<'_> {
    Facts {
      now,
      device: HERE.id,
      listens: &self.listens,
      totals: &self.totals,
      songs: &self.songs,
      pages: &self.pages,
      liked: &self.liked,
      library: &self.library,
      gone: &self.gone,
      refused: &self.refused,
      refused_artists: &self.refused_artists,
      covers: &self.covers,
      rest_days: [5, 6],
    }
  }

  pub fn engine(&self, now: Moment) -> Engine {
    Engine::rebuild(&self.facts(now), Weights::default())
  }
}

pub fn home(at: Moment) -> Now<'static> {
  Now {
    at,
    session: &[],
    usage: Usage::Home,
    playable: None,
    hidden: &[],
    hidden_new: &[],
    refreshes: 0,
    discover: false,
  }
}
