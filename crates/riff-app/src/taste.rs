//! The recommendation engine of the application (`riff_taste`): what it is told, what it is asked, and what it has
//! learned (`taste.json`). It lives in tasks, one at a time: the UI thread never waits for it. Nothing leaves this
//! computer.

use crate::app::{App, Effect};
use crate::backups;
use crate::daily_mixes::WorldName;
use crate::library::split_artists;
use crate::listen_log::{ListenLog, MAX_KEY, SongInfo};
use crate::listen_stats::ListenStats;
use crate::neighbours::Reserve;
use crate::refusals::{Refusals, Slot};
use crate::song_mixes::Rules;
use crate::user_data::{Track, UserData};
use crate::what_follows;
use riff_core::backup;
use riff_core::persist::{self, Loaded, Store};
use riff_taste::{
  Engine, Facts, Listen, Mixes, Moment, Now, Origin, Owned, Page, Pick, Routine, Song, SongId,
  Usage, Weights, Why,
};
use serde::Deserialize as _;
use serde_json::{Map, Value, json};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{Hash as _, Hasher as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

pub const FILE_NAME: &str = backup::TASTE;
pub const VERSION: u64 = 1;
const WRITE_EVERY_MS: i64 = 10 * 60 * 1000;
/// The day of the listener turns at four, as in the engine before it knows their quiet hours.
const TURNS_AT: u8 = 4;
/// Days a song is shown without being played before it rests, and how long.
const SHOWN_DAYS: u8 = 3;
const REST_DAYS: i64 = 7;
const SHOWN_KEPT_DAYS: i64 = 60;
const MAX_SHOWN: usize = 10_000;
/// Songs and pages told while the engine has nothing to do: past this many, it is built again instead.
const MAX_ORDERS: usize = 200;
/// Songs of a row compared with the one chosen in it.
const MAX_ROW: usize = 200;
/// A second panic in a session: no more engine until the next launch.
const MAX_PANICS: u8 = 2;
/// Countries whose days off are Friday and Saturday (CLDR).
const FRIDAY_OFF: [&str; 14] = [
  "BH", "DZ", "EG", "IL", "IQ", "JO", "KW", "LY", "OM", "QA", "SA", "SD", "SY", "YE",
];

/// Names a list: each has its own question and its own last answer.
pub type Row = &'static str;
/// The row of the moment, on the home.
pub const NOW: Row = "now";
/// The "For you" row.
pub const FOR_YOU: Row = "for_you";
/// What follows a list, and the endless radio of "For you".
pub const NEXT: Row = "next";
/// The notes a shuffle is drawn by.
pub const SHUFFLE: Row = "shuffle";
/// The "For you" row of an account: its proposals, sorted.
pub const FOR_YOU_ACCOUNT: Row = "for_you_account";
/// The mixes of the home.
pub const MIXES: Row = "mixes";
/// The habits "Your listening" tells.
pub const HABITS: Row = "habits";

/// Which songs a row holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Songs {
  Known,
  /// Never heard.
  New,
  /// What follows a list: known songs and new ones, out of the worlds of the songs of `leave`.
  Both {
    leave: Vec<SongId>,
  },
  /// These ones, with the note of each: see [`App::taste_notes`]. Nothing else of the question counts.
  Notes(Vec<SongId>),
  /// Proposed by the account, the first first: `places` of them at most, the reserve fills the others.
  Guests {
    ids: Vec<SongId>,
    places: usize,
  },
  /// The mixes of the home, `places` songs each: see [`Engine::mixes`].
  Mixes,
  /// Those with a habit, see [`Engine::habits`].
  Habits,
}

/// A song and its note, `None` for one the engine knows nothing of.
pub type Note = (SongId, Option<f64>);

/// What the engine answers to a question.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
  Picks(Vec<Pick>),
  Notes(Vec<Note>),
  Mixes(Box<Mixes>),
  Habits(Vec<(SongId, Routine)>),
}

/// What a row asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
  pub places: usize,
  pub usage: Usage,
  pub songs: Songs,
  /// Already on the screen or in the queue: left out.
  pub hidden: Vec<SongId>,
  /// Among the new songs, only those of artists never heard.
  pub discover: bool,
  /// With the day, which draw: a "Refresh" asks for another one.
  pub draw: u32,
}

/// A song proposed, with what the engine says of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
  pub track: Track,
  pub pick: Pick,
}

/// A song shown and not played since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
  days: u8,
  last: i64,
}

impl Seen {
  const fn rests(self, today: i64) -> bool {
    self.days >= SHOWN_DAYS && today >= self.last && today - self.last <= REST_DAYS
  }
}

/// The songs shown in the last sixty days.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown(HashMap<SongId, Seen>);

impl Shown {
  /// `true` if it changed anything: a song counts once a day.
  fn see(&mut self, id: &SongId, today: i64) -> bool {
    let seen = self
      .0
      .entry(id.clone())
      .or_insert(Seen { days: 0, last: 0 });
    if seen.days > 0 && seen.last == today || seen.rests(today) {
      return false;
    }
    seen.days = if seen.days >= SHOWN_DAYS {
      1
    } else {
      seen.days + 1
    };
    seen.last = today;
    true
  }

  fn trim(&mut self, today: i64) {
    self
      .0
      .retain(|_, seen| seen.last.abs_diff(today) <= SHOWN_KEPT_DAYS as u64);
    if self.0.len() > MAX_SHOWN {
      let mut days: Vec<i64> = self.0.values().map(|seen| seen.last).collect();
      days.sort_unstable();
      let oldest = days[days.len() - MAX_SHOWN];
      self.0.retain(|_, seen| seen.last > oldest);
    }
  }

  fn resting(&self, today: i64) -> impl Iterator<Item = &SongId> {
    let resting = self.0.iter().filter(move |(_, seen)| seen.rests(today));
    resting.map(|(id, _)| id)
  }
}

/// Content of `taste.json`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Saved {
  pub weights: Weights,
  pub shown: Shown,
  pub refused: Refusals,
  /// The names of the worlds of the Daily Mixes.
  pub worlds: Vec<WorldName>,
}

impl Saved {
  #[must_use]
  pub fn to_json(&self) -> Vec<u8> {
    let shown: Map<String, Value> = self
      .shown
      .0
      .iter()
      .map(|(id, seen)| (id.as_str().to_string(), json!([seen.days, seen.last])))
      .collect();
    let worlds: Vec<Value> = self.worlds.iter().map(WorldName::to_json).collect();
    serde_json::to_vec(&json!({
      "version": VERSION,
      "weights": self.weights,
      "shown": shown,
      "refused": self.refused.to_json(),
      "worlds": worlds,
    }))
    .unwrap_or_default()
  }

  /// What is unreadable is left out, the rest stays.
  pub(crate) fn from_map(map: &Map<String, Value>) -> Self {
    let weights = map.get("weights").map(Weights::deserialize);
    let shown = map.get("shown").and_then(Value::as_object);
    let mut shown = Shown(
      shown
        .into_iter()
        .flatten()
        .filter(|(id, _)| !id.is_empty() && id.chars().count() <= MAX_KEY)
        .filter_map(|(id, seen)| {
          let days = u8::try_from(seen.get(0)?.as_u64()?).ok()?;
          let last = seen.get(1)?.as_i64()?;
          (1..=SHOWN_DAYS)
            .contains(&days)
            .then(|| (SongId::new(id), Seen { days, last }))
        })
        .collect(),
    );
    if let Some(latest) = shown.0.values().map(|seen| seen.last).max() {
      shown.trim(latest);
    }
    Self {
      weights: weights.and_then(Result::ok).unwrap_or_default(),
      shown,
      refused: Refusals::from_json(map.get("refused")),
      worlds: WorldName::read_all(map.get("worlds")),
    }
  }

  /// Missing, unreadable or damaged (set aside): nothing learned yet. Newer version: the same, and the file is left
  /// untouched for the whole session.
  fn load(path: &Path, now_ms: i64) -> Self {
    let store = Store::for_path(path);
    let Loaded::Ok(map) = store.load_object(u64::try_from(now_ms).unwrap_or(0)) else {
      return Self::default();
    };
    let version = map.get("version").and_then(Value::as_u64);
    if version.is_some_and(|version| version > VERSION) {
      store.lock_writes();
      return Self::default();
    }
    Self::from_map(&map)
  }
}

/// A write of `taste.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteJob {
  pub path: PathBuf,
  pub saved: Saved,
  generation: u64,
  /// The damaged copies set aside go too.
  forget: bool,
}

impl WriteJob {
  pub fn run(&self) {
    let store = Store::for_path(&self.path);
    self.done(store.write(self.generation, &self.saved.to_json()));
  }

  /// The last write of the session, on the UI thread.
  pub fn close(&self) {
    self.done(Store::for_path(&self.path).write_final(&self.saved.to_json()));
  }

  fn done(&self, written: std::io::Result<persist::Written>) {
    if let Err(err) = written {
      tracing::warn!(error = %err, "writing taste.json");
    }
    if self.forget {
      persist::forget_aside(&self.path);
    }
  }
}

/// The engine, and what must not enter it as new.
struct Mind {
  engine: Engine,
  rules: Rules,
}

/// Only ever locked by a task.
#[derive(Clone, Default)]
pub struct Held(Arc<Mutex<Option<Mind>>>);

impl fmt::Debug for Held {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("Held")
  }
}

impl PartialEq for Held {
  fn eq(&self, other: &Self) -> bool {
    Arc::ptr_eq(&self.0, &other.0)
  }
}

/// A track of the library, as little as the engine needs of it.
#[derive(Debug, Clone, PartialEq)]
struct Line {
  id: SongId,
  info: SongInfo,
  album: Option<String>,
  /// Folder of a local file.
  folder: Option<String>,
}

/// Everything the engine is built from, cheap to gather: what costs is done by the task.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
  pub dir: PathBuf,
  now: Moment,
  log: Arc<ListenLog>,
  reserve: Reserve,
  platform: String,
  favorites: Vec<Track>,
  local: Vec<Line>,
  listed: Vec<Line>,
  avoid: Value,
  /// The disliked ones alone.
  disliked: ListenStats,
  blocked_artists: Vec<String>,
  rest_days: [u8; 2],
  /// What was learned, unless the file is still to be read.
  weights: Option<Weights>,
  /// The file is to be read.
  read: bool,
}

/// A question, as it stood when its task started.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
  row: Row,
  number: u64,
  wanted: Wanted,
  now: Moment,
  /// Playing now, and not told to the engine yet.
  current: Option<SongId>,
  hidden: Vec<SongId>,
  hidden_new: Vec<SongId>,
  playable: Option<HashSet<SongId>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Order {
  Rebuild(Box<Input>),
  /// A closed listen, its song, and the row it was chosen in.
  Heard {
    listen: Box<Listen>,
    song: Box<Song>,
    shown: Vec<SongId>,
  },
  Meet(Vec<Song>),
  Open(Page),
  Ask(Box<Question>),
  #[cfg(test)]
  Panic,
}

/// Work for the engine, off the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
  epoch: u64,
  engine: Held,
  pub orders: Vec<Order>,
}

/// What a task brings back.
#[derive(Debug, Clone, Default)]
pub struct Done {
  epoch: u64,
  weights: Option<Weights>,
  /// The file, when the task read it.
  saved: Option<Saved>,
  learned: bool,
  answers: Vec<(Row, u64, Answer)>,
  failed: bool,
}

fn line(track: &Track, platform: &str) -> Line {
  let text = |field: &Option<String>| field.clone().unwrap_or_default();
  Line {
    id: song_id(track, platform),
    info: SongInfo {
      title: text(&track.title),
      artist: text(&track.artist),
      seconds: track
        .duration
        .filter(|seconds| *seconds >= 1.0)
        .map(|seconds| seconds.round() as u32),
    },
    album: track.album.clone().filter(|album| !album.is_empty()),
    folder: None,
  }
}

/// The id of a track, as the listening log writes it.
pub(crate) fn song_id(track: &Track, platform: &str) -> SongId {
  let id = track.canonical_id(platform);
  let end = id.char_indices().nth(MAX_KEY).map(|(end, _)| end);
  SongId::new(end.and_then(|end| id.get(..end)).unwrap_or(&id))
}

fn song_of(id: SongId, info: &SongInfo) -> Song {
  Song {
    id,
    title: info.title.clone(),
    artist: info.artist.clone(),
    artists: artists_of(&info.artist),
    album: None,
    seconds: info.seconds,
    year: None,
    video: None,
    lyrics: None,
  }
}

/// No name is no artist: the songs without one are not all by the same.
fn artists_of(artist: &str) -> Vec<String> {
  if artist.trim().is_empty() || artist.eq_ignore_ascii_case("unknown artist") {
    Vec::new()
  } else {
    split_artists(artist)
  }
}

/// Adds to `song` what it does not tell.
fn complete(song: &mut Song, other: Song) {
  if song.title.is_empty() {
    song.title = other.title;
  }
  if song.artists.is_empty() {
    (song.artist, song.artists) = (other.artist, other.artists);
  }
  song.album = song.album.take().or(other.album);
  song.seconds = song.seconds.or(other.seconds);
  song.year = song.year.or(other.year);
  song.video = song.video.or(other.video);
  song.lyrics = song.lyrics.or(other.lyrics);
}

/// The track an id names, for the rules that read tracks.
fn bare_track(song: &Song) -> Track {
  let (platform, id) = song.id.as_str().split_once(':').unwrap_or_default();
  Track {
    id: Some(id.to_string()),
    platform: Some(platform.to_string()),
    title: Some(song.title.clone()),
    artist: Some(song.artist.clone()),
    ..Track::default()
  }
}

impl Input {
  /// Builds the engine; what is left to learn from the log is learned on the way. `before`: what the engine it
  /// replaces has learned.
  fn build(self, before: Option<Weights>) -> (Mind, Option<Saved>, bool) {
    let saved = self
      .read
      .then(|| Saved::load(&self.dir.join(FILE_NAME), self.now.ms));
    let weights = before
      .or(self.weights)
      .or_else(|| saved.as_ref().map(|saved| saved.weights.clone()))
      .unwrap_or_default();

    let (told, on_disk, totals) = ListenLog::read_all(&self.dir);
    // Those in memory first: the archive rounds the times it keeps.
    let mut listens = self.log.listens().to_vec();
    listens.extend(on_disk);
    let mut songs: HashMap<SongId, Song> = HashMap::new();
    let mut add = |song: Song| match songs.entry(song.id.clone()) {
      std::collections::hash_map::Entry::Occupied(mut known) => complete(known.get_mut(), song),
      std::collections::hash_map::Entry::Vacant(free) => {
        free.insert(song);
      }
    };
    // The log first: it holds the length as measured.
    for listen in self.log.listens() {
      if let Some(info) = self.log.song(&listen.song) {
        add(song_of(listen.song.clone(), info));
      }
    }
    for mut song in told {
      song.artists = artists_of(&song.artist);
      add(song);
    }
    self.reserve.songs().for_each(&mut add);
    let liked: Vec<Line> = self
      .favorites
      .iter()
      .map(|track| line(track, &self.platform))
      .collect();
    for line in liked.iter().chain(&self.local).chain(&self.listed) {
      let mut song = song_of(line.id.clone(), &line.info);
      song.album.clone_from(&line.album);
      add(song);
    }

    let data = UserData {
      platform: self.platform,
      favorites: self.favorites,
      ..UserData::default()
    };
    let rules = Rules::new(&data, &self.disliked, &self.avoid);
    let pages: Vec<Page> = self.reserve.pages().collect();
    // Only a song listed beside another may be new, and looking for covers takes as long as there are likes.
    let mut may_be_new: HashSet<&SongId> = pages.iter().flat_map(Page::neighbours).collect();
    for listen in &listens {
      may_be_new.remove(&listen.song);
    }
    let (mut refused, mut covers) = (Vec::new(), Vec::new());
    for song in songs.values() {
      if rules.refused(&bare_track(song)) {
        refused.push(song.id.clone());
      } else if may_be_new.contains(&song.id) && rules.covers(&song.artist, &song.title) {
        covers.push(song.id.clone());
      }
    }
    let held: HashSet<&SongId> = liked
      .iter()
      .chain(&self.local)
      .chain(&self.listed)
      .map(|line| &line.id)
      .collect();
    let gone: Vec<SongId> = listens
      .iter()
      .map(|listen| &listen.song)
      .chain(totals.iter().map(|total| &total.song))
      .filter(|id| id.as_str().starts_with("local:") && !held.contains(id))
      .cloned()
      .collect();
    let library: Vec<Owned> = self
      .local
      .iter()
      .map(|line| Owned {
        song: line.id.clone(),
        folder: line.folder.clone(),
      })
      .collect();
    let liked: Vec<SongId> = liked.into_iter().map(|line| line.id).collect();
    let songs: Vec<Song> = songs.into_values().collect();
    let facts = Facts {
      now: self.now,
      device: riff_taste::DeviceId(self.log.device()),
      listens: &listens,
      totals: &totals,
      songs: &songs,
      pages: &pages,
      liked: &liked,
      library: &library,
      gone: &gone,
      refused: &refused,
      refused_artists: &self.blocked_artists,
      covers: &covers,
      rest_days: self.rest_days,
    };
    let since = weights.learned;
    let engine = Engine::replay(&facts, weights.clone(), since);
    let learned = *engine.weights() != weights;
    (Mind { engine, rules }, saved, learned)
  }
}

impl Question {
  fn answer(&self, engine: &Engine) -> Answer {
    let mut session = engine.session(self.now).to_vec();
    if let Some(current) = &self.current {
      session.push(current.clone());
    }
    let now = Now {
      at: self.now,
      session: &session,
      usage: self.wanted.usage,
      playable: self.playable.as_ref(),
      hidden: &self.hidden,
      hidden_new: &self.hidden_new,
      refreshes: self.wanted.draw,
      discover: self.wanted.discover,
    };
    Answer::Picks(match &self.wanted.songs {
      Songs::Mixes => {
        return Answer::Mixes(Box::new(engine.mixes(&now, self.wanted.places)));
      }
      Songs::Known => engine.known(&now, self.wanted.places),
      Songs::New => engine.fresh(&now, self.wanted.places),
      Songs::Both { leave } => what_follows::both(engine, &now, self.wanted.places, leave),
      Songs::Guests { ids, places } => {
        let mut picks = engine.guests(&now, ids, (*places).min(self.wanted.places));
        // A column of one song is not left in the middle of the row.
        if picks.len() > 4 && picks.len() % 4 == 1 {
          picks.pop();
        }
        let mut hidden = now.hidden.to_vec();
        hidden.extend(picks.iter().map(|pick| pick.song.clone()));
        let now = Now {
          hidden: &hidden,
          ..now
        };
        let left = self.wanted.places - picks.len();
        picks.extend(engine.fresh(&now, left));
        picks
      }
      Songs::Habits => return Answer::Habits(engine.habits(&now, self.wanted.places)),
      Songs::Notes(songs) => {
        // Of the moment alone: the song that plays says nothing of the order of a list.
        let now = Now {
          session: &[],
          ..now
        };
        let notes = engine.notes_of(&now, songs);
        return Answer::Notes(songs.iter().cloned().zip(notes).collect());
      }
    })
  }
}

impl Job {
  /// Takes the orders one after the other. A panic takes the engine with it, and nothing else.
  #[must_use]
  pub fn run(self) -> Done {
    let Self {
      epoch,
      engine,
      orders,
    } = self;
    let mut engine = engine.0.lock().unwrap_or_else(PoisonError::into_inner);
    let mut done = Done {
      epoch,
      ..Done::default()
    };
    let worked = catch_unwind(AssertUnwindSafe(|| {
      for order in orders {
        follow(order, &mut engine, &mut done);
      }
    }));
    if worked.is_err() {
      *engine = None;
      return Done::lost(epoch);
    }
    done.weights = engine.as_ref().map(|mind| mind.engine.weights().clone());
    done
  }

  #[must_use]
  pub const fn epoch(&self) -> u64 {
    self.epoch
  }
}

impl Done {
  /// The task never ended well.
  #[must_use]
  pub fn lost(epoch: u64) -> Self {
    Self {
      epoch,
      failed: true,
      ..Self::default()
    }
  }
}

fn follow(order: Order, held: &mut Option<Mind>, done: &mut Done) {
  if let Order::Rebuild(input) = order {
    // The old one goes first: two of them would take twice the memory.
    let before = held.take().map(|mind| mind.engine.weights().clone());
    let (mind, saved, learned) = input.build(before);
    *held = Some(mind);
    done.saved = saved;
    done.learned |= learned;
    return;
  }
  let Some(Mind { engine, rules }) = held else {
    return;
  };
  match order {
    Order::Rebuild(_) => {}
    Order::Heard {
      listen,
      song,
      shown,
    } => {
      if !engine.has_met(&song.id) {
        engine.meet(&song);
      }
      done.learned |= engine.lesson(&listen, &shown);
      engine.hear(&listen);
    }
    // A song without a title is never proposed: neither is a cover of a like, nor what was refused.
    Order::Meet(songs) => songs
      .iter()
      .filter(|song| !rules.covers(&song.artist, &song.title) && !rules.refused(&bare_track(song)))
      .for_each(|song| engine.meet(song)),
    Order::Open(page) => engine.open(&page),
    Order::Ask(question) => {
      let answer = question.answer(engine);
      done.answers.push((question.row, question.number, answer));
    }
    #[cfg(test)]
    Order::Panic => panic!("asked by a test"),
  }
}

#[derive(Debug, Clone, Default)]
struct RowState {
  /// Of the last question: an answer to an older one is dropped.
  number: u64,
  /// Asked, and not in a task yet.
  waiting: Option<Wanted>,
  /// In the task under way.
  asked: Option<Wanted>,
  list: Vec<Proposal>,
  notes: Vec<Note>,
  /// The last mixes, until they are taken.
  mixes: Option<Box<Mixes>>,
  habits: Vec<(SongId, Routine)>,
  /// When the answer held came.
  at: Option<Moment>,
}

/// What the application knows of the engine.
#[derive(Debug, Clone)]
pub struct Taste {
  engine: Held,
  /// Changes when what a task works on is to be forgotten: what it brings back is then dropped.
  epoch: u64,
  /// A task is under way.
  busy: bool,
  /// Files of the log being replaced: they are read once they are written.
  held: u32,
  orders: Vec<Order>,
  rows: HashMap<Row, RowState>,
  /// The engine is to be built, whether asked for something or not.
  needed: bool,
  /// What it was last built from, see [`App::taste_print`], and on which day.
  built: Option<(u64, i64)>,
  /// `None`: in the file, not read yet.
  weights: Option<Weights>,
  /// The listens were replaced: everything is learned again.
  anew: bool,
  shown: Shown,
  pub(crate) refused: Refusals,
  pub(crate) worlds: Vec<WorldName>,
  /// The file was read, or what it holds is to be forgotten: it may be written.
  loaded: bool,
  dirty: bool,
  touched: bool,
  cleared: bool,
  written_at: Option<i64>,
  /// The row the current song was started from.
  row: Vec<SongId>,
  panics: u8,
}

impl Default for Taste {
  fn default() -> Self {
    Self {
      engine: Held::default(),
      epoch: 0,
      busy: false,
      held: 0,
      orders: Vec::new(),
      rows: HashMap::new(),
      needed: true,
      built: None,
      weights: None,
      anew: false,
      shown: Shown::default(),
      refused: Refusals::default(),
      worlds: Vec::new(),
      loaded: false,
      dirty: false,
      touched: false,
      cleared: false,
      written_at: None,
      row: Vec::new(),
      panics: 0,
    }
  }
}

impl Taste {
  /// Leaves the engine to the task that may hold it, whose results no longer count.
  fn drop_engine(&mut self) {
    self.epoch += 1;
    self.engine = Held::default();
    self.orders.clear();
    self.needed = true;
    self.built = None;
    for row in self.rows.values_mut() {
      row.waiting = row.waiting.take().or(row.asked.take());
    }
  }

  /// Recommendations are off: nothing in memory, and the file is read again if they come back.
  fn rest(&mut self) {
    let (busy, held, panics, epoch) = (self.busy, self.held, self.panics, self.epoch + 1);
    let (anew, cleared) = (self.anew, self.cleared);
    *self = Self {
      epoch,
      busy,
      held,
      anew,
      panics,
      // What was just cleared is not read again: its write may still be on its way.
      cleared,
      loaded: cleared,
      weights: cleared.then(Weights::default),
      ..Self::default()
    };
  }

  fn is_resting(&self) -> bool {
    self.loaded == self.cleared
      && self.built.is_none()
      && self.shown.0.is_empty()
      && self.refused.is_empty()
      && self.orders.is_empty()
      && self.rows.is_empty()
      && self.row.is_empty()
  }

  /// What `taste.json` would hold, once it was read.
  pub(crate) fn saved(&self) -> Option<Saved> {
    self.loaded.then(|| Saved {
      weights: self.weights.clone().unwrap_or_default(),
      shown: self.shown.clone(),
      refused: self.refused.clone(),
      worlds: self.worlds.clone(),
    })
  }

  /// The rows still waiting, which nothing will answer.
  fn give_up(&mut self) -> Vec<Row> {
    let waiting = self.rows.iter_mut().filter_map(|(row, state)| {
      let waited = state.waiting.take().is_some() | state.asked.take().is_some();
      waited.then_some(*row)
    });
    waiting.collect()
  }

  fn tell(&mut self, order: Order) {
    // The engine to come is built from what this would tell.
    if self.needed && !self.busy {
      return;
    }
    if self.orders.len() >= MAX_ORDERS {
      self.orders.clear();
      self.needed = true;
      return;
    }
    self.orders.push(order);
  }
}

impl App {
  /// One question for `row`: its answer comes later in [`App::taste_list`], which keeps the last one until then, and
  /// [`App::taste_answered`] is told. `false`: no answer will come, the recommendations are off or their engine failed.
  pub fn ask_taste(&mut self, row: Row, wanted: Wanted) -> bool {
    if !self.settings.home_wave || self.taste.panics >= MAX_PANICS {
      return false;
    }
    let state = self.taste.rows.entry(row).or_default();
    state.number += 1;
    state.asked = None;
    state.waiting = Some(wanted);
    true
  }

  /// The last question of `row` was answered, in [`App::taste_list`]; `false`: it never will be.
  fn taste_answered(&mut self, row: Row, answered: bool) -> Vec<Effect> {
    match row {
      NOW => self.now_answered(answered),
      FOR_YOU => self.for_you_answered(answered),
      FOR_YOU_ACCOUNT => self.guests_answered(answered),
      NEXT => self.next_answered(answered),
      MIXES => self.mixes_answered(answered),
      HABITS => {
        self.refresh_learned();
        Vec::new()
      }
      SHUFFLE => self.shuffle_answered(answered),
      _ => Vec::new(),
    }
  }

  /// The last answer for `row`.
  #[must_use]
  pub fn taste_list(&self, row: Row) -> &[Proposal] {
    self.taste.rows.get(row).map_or(&[], |state| &state.list)
  }

  /// The last notes for `row`, in the order they were asked.
  #[must_use]
  pub fn taste_notes(&self, row: Row) -> &[Note] {
    self.taste.rows.get(row).map_or(&[], |state| &state.notes)
  }

  /// A question of `row` is still to be answered.
  pub(crate) fn taste_waits(&self, row: Row) -> bool {
    let state = self.taste.rows.get(row);
    state.is_some_and(|state| state.waiting.is_some() || state.asked.is_some())
  }

  /// The mixes of the last answer for `row`, once.
  pub(crate) fn taste_mixes(&mut self, row: Row) -> Option<Box<Mixes>> {
    self.taste.rows.get_mut(row)?.mixes.take()
  }

  /// The songs with a habit, the surest first.
  pub(crate) fn taste_habits(&self) -> &[(SongId, Routine)] {
    self
      .taste
      .rows
      .get(HABITS)
      .map_or(&[], |state| &state.habits)
  }

  /// What the engine said of this song in an answer still held, the one of `row` first, and when.
  pub(crate) fn taste_why(&self, row: Row, id: &SongId) -> Option<(Why, Moment)> {
    let rows = [row, NOW, FOR_YOU, FOR_YOU_ACCOUNT, MIXES, NEXT];
    let rows = rows.iter().filter_map(|row| self.taste.rows.get(row));
    rows.into_iter().find_map(|state| {
      let held = state.list.iter().find(|one| one.pick.song == *id)?;
      Some((held.pick.why.clone(), state.at?))
    })
  }

  /// As if the engine had answered `row`.
  #[cfg(test)]
  pub(crate) fn taste_give(&mut self, row: Row, list: Vec<Proposal>) {
    let at = Some(self.clock.moment());
    let state = self.taste.rows.entry(row).or_default();
    (state.list, state.at) = (list, at);
    self.taste_answered(row, true);
  }

  #[cfg(test)]
  pub(crate) fn taste_wanted(&self, row: Row) -> Option<&Wanted> {
    let state = self.taste.rows.get(row)?;
    state.waiting.as_ref().or(state.asked.as_ref())
  }

  /// The day of the listener, as what was shown or refused is dated.
  pub(crate) fn taste_today(&self) -> i64 {
    self.clock.moment().day(TURNS_AT)
  }

  /// These songs stayed two seconds on the screen.
  pub fn taste_shown(&mut self, ids: &[SongId]) -> Option<Effect> {
    if !self.settings.home_wave || self.private() || !self.taste.loaded {
      return None;
    }
    let today = self.taste_today();
    let mut any = false;
    for id in ids {
      any |= self.taste.shown.see(id, today);
    }
    if !any {
      return None;
    }
    self.taste.shown.trim(today);
    self.taste_changed()
  }

  /// The worlds have these names now: kept once the file is read, so that it is not written over.
  pub(crate) fn taste_named(&mut self, worlds: Vec<WorldName>) -> Option<Effect> {
    if !self.taste.loaded || self.taste.worlds == worlds {
      return None;
    }
    self.taste.worlds = worlds;
    self.taste_changed()
  }

  /// The listens were replaced as a whole, by an import or a copy, and their files are written, or
  /// [`App::taste_hold`] was called: everything is learned again from them.
  pub(crate) fn taste_replaced(&mut self) {
    let taste = &mut self.taste;
    taste.drop_engine();
    taste.weights = None;
    taste.anew = true;
    // Closed before that, the next launch does it.
    taste.touched = true;
    self.now_reset();
    self.mixes_reset();
  }

  /// Listens joined the log: the engine is built again from it, and what was learned stays.
  pub(crate) fn taste_extended(&mut self) {
    self.taste.drop_engine();
  }

  /// The files of the log are about to be replaced: nothing reads them until [`App::taste_release`].
  pub(crate) const fn taste_hold(&mut self) {
    self.taste.held += 1;
  }

  pub(crate) const fn taste_release(&mut self) {
    self.taste.held = self.taste.held.saturating_sub(1);
  }

  /// The songs shown, as a copy holds them.
  pub(crate) fn taste_restored(&mut self, saved: Saved) {
    let taste = &mut self.taste;
    taste.shown = saved.shown;
    taste.refused = saved.refused;
    taste.worlds = saved.worlds;
    taste.loaded = true;
    taste.dirty = true;
    taste.touched = true;
  }

  /// Everything learned from the listener goes at once, on the disk too.
  pub(crate) fn taste_clear(&mut self) -> Effect {
    let taste = &mut self.taste;
    taste.drop_engine();
    // A question that waits is kept: the engine built from nothing answers it.
    for row in taste.rows.values_mut() {
      row.list.clear();
      row.notes.clear();
      row.mixes = None;
      row.habits.clear();
    }
    taste.row.clear();
    taste.worlds.clear();
    taste.weights = Some(Weights::default());
    taste.anew = false;
    taste.shown = Shown::default();
    taste.refused = Refusals::default();
    taste.loaded = true;
    taste.touched = true;
    taste.cleared = true;
    self.now_reset();
    self.mixes_reset();
    self.taste_write()
  }

  fn write_job(&self) -> WriteJob {
    let path = backups::data_dir().join(FILE_NAME);
    WriteJob {
      generation: Store::for_path(&path).generation(),
      path,
      saved: self.taste.saved().unwrap_or_default(),
      forget: self.taste.cleared,
    }
  }

  fn taste_write(&mut self) -> Effect {
    self.taste.dirty = false;
    self.taste.written_at = Some(self.clock.ms());
    Effect::WriteTaste(Box::new(self.write_job()))
  }

  /// The listener decided something: written at once, or as soon as the file is read.
  pub(crate) fn taste_decided(&mut self) -> Option<Effect> {
    self.taste.dirty = true;
    self.taste.touched = true;
    self.taste.loaded.then(|| self.taste_write())
  }

  /// Something to keep: written now, unless it was less than ten minutes ago.
  fn taste_changed(&mut self) -> Option<Effect> {
    self.taste.dirty = true;
    self.taste.touched = true;
    let now = self.clock.ms();
    let waits = self
      .taste
      .written_at
      .is_some_and(|at| (0..WRITE_EVERY_MS).contains(&now.saturating_sub(at)));
    (!waits).then(|| self.taste_write())
  }

  /// The closing write, if this session changed anything.
  pub(crate) fn close_taste(&mut self) -> Option<Effect> {
    // No task starts any more.
    self.taste.panics = MAX_PANICS;
    let taste = &self.taste;
    let learned = taste.loaded && taste.touched && self.settings.home_wave;
    // Off, only a clear that may not have reached the disk yet is written.
    (learned || taste.cleared).then(|| Effect::CloseTaste(Box::new(self.write_job())))
  }

  /// A song starts: the row it was started from is what the listener chose among.
  pub(crate) fn taste_started(&mut self) {
    let from_row = matches!(
      self.player.asked.origin,
      Origin::ForYou | Origin::Now | Origin::Mix
    );
    let row = if from_row && self.settings.home_wave && self.jam.is_none() && !self.private() {
      let platform = &self.data.platform;
      let queue = self.player.queue.iter().take(MAX_ROW);
      queue.map(|track| song_id(track, platform)).collect()
    } else {
      Vec::new()
    };
    self.taste.row = row;
  }

  /// The listen that began at `start_ms` has just entered the log. Never one of private listening.
  pub(crate) fn taste_heard(&mut self, start_ms: i64) {
    if !self.settings.home_wave || self.private() {
      return;
    }
    let log = &self.journal.log;
    let listens = log.listens().iter().rev();
    let Some(listen) = listens
      .filter(|listen| listen.device.id.0 == log.device())
      .find(|listen| listen.start.ms == start_ms)
    else {
      return;
    };
    let mut song = song_of(
      listen.song.clone(),
      &log.song(&listen.song).cloned().unwrap_or_default(),
    );
    if let Some(described) = self.reserve.song(&listen.song) {
      complete(&mut song, described);
    }
    // Played, wherever from: it may be shown again.
    let played = self.taste.shown.0.remove(&listen.song).is_some();
    let order = Order::Heard {
      listen: Box::new(listen.clone()),
      song: Box::new(song),
      shown: self.taste.row.clone(),
    };
    self.taste.dirty |= played;
    self.taste.touched |= played;
    self.taste.tell(order);
  }

  /// The reserve has just described these songs.
  pub(crate) fn taste_described(&mut self, ids: impl IntoIterator<Item = SongId>) {
    if self.taste.is_resting() {
      return;
    }
    let songs: Vec<Song> = ids
      .into_iter()
      .filter_map(|id| self.reserve.song(&id))
      .collect();
    if !songs.is_empty() {
      self.taste.tell(Order::Meet(songs));
    }
  }

  /// The reserve has just received the page of this song.
  pub(crate) fn taste_page(&mut self, id: &SongId) {
    if self.taste.is_resting() {
      return;
    }
    if let Some(page) = self.reserve.page(id) {
      self.taste_described(page.neighbours().iter().chain([id]).cloned());
      self.taste.tell(Order::Open(page));
    }
  }

  /// Private listening changed: an answer on its way knew the song that plays, and is asked for again without it.
  pub(crate) fn taste_private(&mut self) {
    for state in self.taste.rows.values_mut() {
      if let Some(asked) = state.asked.take() {
        state.number += 1;
        state.waiting = Some(asked);
      }
    }
    self.taste.row.clear();
    // The page of that song was just taken out of the reserve.
    self.taste.built = None;
    let kept = |order: &Order| !matches!(order, Order::Meet(_) | Order::Open(_));
    self.taste.orders.retain(kept);
  }

  fn rest_days(&self) -> [u8; 2] {
    let country = self.explore_country();
    if country.is_some_and(|code| FRIDAY_OFF.contains(&code.as_str())) {
      [4, 5]
    } else {
      [5, 6]
    }
  }

  /// Whether the day of the listener is one off, where they are.
  pub(crate) fn day_off(&self) -> bool {
    self.day_off_at(self.clock.moment())
  }

  pub(crate) fn day_off_at(&self, at: Moment) -> bool {
    self.rest_days().contains(&at.weekday(TURNS_AT))
  }

  /// Everything but the listens that the engine is built from, as one number: when it changes, the engine is stale.
  fn taste_print(&self) -> u64 {
    let mut print = DefaultHasher::new();
    let data = &self.data;
    data.platform.hash(&mut print);
    // The smart playlists follow the listens, and hold nothing of their own.
    let own = data.playlists.iter().filter(|list| list.rules.is_none());
    let lists = own.map(|playlist| &playlist.tracks);
    for tracks in [&data.favorites, &data.local_files]
      .into_iter()
      .chain(lists)
    {
      tracks.len().hash(&mut print);
      for track in tracks {
        (&track.platform, &track.id, &track.url).hash(&mut print);
        if track.id.is_none() && track.url.is_none() {
          (&track.title, &track.artist).hash(&mut print);
        }
      }
    }
    let avoid = data.wave_avoid(self.clock.ms());
    avoid.to_string().hash(&mut print);
    data.blocked_artists.hash(&mut print);
    for (key, _) in self.stats.tracks.iter().filter(|(_, stat)| stat.disliked()) {
      key.hash(&mut print);
    }
    self.rest_days().hash(&mut print);
    print.finish()
  }

  fn taste_input(&self) -> Input {
    let data = &self.data;
    let platform = &data.platform;
    let local = data.local_files.iter().map(|track| Line {
      folder: track
        .path
        .as_deref()
        .and_then(|path| Path::new(path).parent())
        .map(|folder| folder.to_string_lossy().into_owned()),
      ..line(track, platform)
    });
    let own = data.playlists.iter().filter(|list| list.rules.is_none());
    let listed = own.flat_map(|playlist| &playlist.tracks);
    let disliked = self.stats.tracks.iter().filter(|(_, stat)| stat.disliked());
    Input {
      dir: backups::data_dir(),
      now: self.clock.moment(),
      log: Arc::clone(&self.journal.log),
      reserve: self.reserve.clone(),
      platform: platform.clone(),
      favorites: data.favorites.clone(),
      local: local.collect(),
      listed: listed.map(|track| line(track, platform)).collect(),
      avoid: data.wave_avoid(self.clock.ms()),
      disliked: ListenStats {
        tracks: disliked
          .map(|(key, stat)| (key.clone(), stat.clone()))
          .collect(),
      },
      blocked_artists: data.blocked_artists.clone(),
      rest_days: self.rest_days(),
      weights: if self.taste.anew {
        Some(Weights::default())
      } else {
        self.taste.weights.clone()
      },
      read: !self.taste.loaded,
    }
  }

  /// What can be played as far as Riff knows, without trying to open anything: a network share that is off would
  /// hold the answer for twenty seconds. `None`: everything.
  fn taste_playable(&self) -> Option<HashSet<SongId>> {
    if !self.ui.home.offline {
      return None;
    }
    let data = &self.data;
    let saved = self.offline.index.tracks.keys();
    let cached = data
      .favorites
      .iter()
      .chain(data.playlists.iter().flat_map(|playlist| &playlist.tracks))
      .chain(&data.history)
      .filter(|track| track.is_cached)
      .chain(&data.local_files);
    Some(
      saved
        .map(|key| SongId::new(key))
        .chain(cached.map(|track| song_id(track, &data.platform)))
        .collect(),
    )
  }

  fn question(&self, row: Row, number: u64, mut wanted: Wanted) -> Question {
    let now = self.clock.moment();
    let platform = &self.data.platform;
    let told = !self.private()
      && !self.blind_active()
      && self.jam.is_none()
      && (self.playback.is_playing || self.sounding());
    let current = self.player.current.as_ref().filter(|_| told);
    let missing = self.data.local_files.iter().filter(|track| {
      let path = track.path.as_deref();
      path.is_some_and(|path| self.ui.local_missing.contains(path))
    });
    let (refused, today) = (&self.taste.refused, now.day(TURNS_AT));
    let around = refused
      .less(today)
      .filter_map(|id| self.reserve.page(id))
      .flat_map(|page| page.neighbours().to_vec());
    let hidden = self
      .taste
      .shown
      .resting(today)
      .chain(refused.held(Slot::of(now.hour()), today))
      .chain(self.reserve.lost_ids(now))
      .cloned()
      .chain(missing.map(|track| song_id(track, platform)))
      .chain(std::mem::take(&mut wanted.hidden))
      .collect();
    Question {
      row,
      number,
      wanted,
      now,
      current: current.map(|track| song_id(track, platform)),
      hidden,
      hidden_new: around.collect(),
      playable: self.taste_playable(),
    }
  }

  /// After each message: starts a task if there is something to do and none is under way.
  pub(crate) fn taste_step(&mut self) -> Vec<Effect> {
    if !self.settings.home_wave {
      let waiting = self.taste.give_up();
      if !self.taste.is_resting() {
        self.taste.rest();
      }
      return self.taste_unanswered(waiting);
    }
    self.taste_task().into_iter().collect()
  }

  fn taste_unanswered(&mut self, rows: Vec<Row>) -> Vec<Effect> {
    let each = rows.into_iter();
    each
      .flat_map(|row| self.taste_answered(row, false))
      .collect()
  }

  fn taste_task(&mut self) -> Option<Effect> {
    let taste = &self.taste;
    if taste.busy
      || taste.held > 0
      || taste.panics >= MAX_PANICS
      || !self.reserve.loaded
      || self.journal.read_log().is_none()
    {
      return None;
    }
    let asked = taste.rows.values().any(|row| row.waiting.is_some());
    let heard = taste
      .orders
      .iter()
      .any(|order| !matches!(order, Order::Meet(_) | Order::Open(_)));
    if !(taste.needed || asked || heard) {
      return None;
    }
    let mut orders = std::mem::take(&mut self.taste.orders);
    if self.taste.needed || asked {
      let built = (self.taste_print(), self.clock.moment().day(TURNS_AT));
      if self.taste.needed || self.taste.built != Some(built) {
        // After the listens that waited: the engine they were heard by learns from their row. The rest is in what
        // the new one is built from.
        orders.retain(|order| !matches!(order, Order::Meet(_) | Order::Open(_)));
        orders.push(Order::Rebuild(Box::new(self.taste_input())));
        self.taste.built = Some(built);
        self.taste.needed = false;
      }
    }
    let waiting: Vec<(Row, u64, Wanted)> = self
      .taste
      .rows
      .iter_mut()
      .filter_map(|(row, state)| {
        let wanted = state.waiting.take()?;
        state.asked = Some(wanted.clone());
        Some((*row, state.number, wanted))
      })
      .collect();
    for (row, number, wanted) in waiting {
      let question = self.question(row, number, wanted);
      orders.push(Order::Ask(Box::new(question)));
    }
    self.taste.busy = true;
    Some(Effect::Taste(Box::new(Job {
      epoch: self.taste.epoch,
      engine: self.taste.engine.clone(),
      orders,
    })))
  }

  pub(crate) fn taste_done(&mut self, done: Done) -> Vec<Effect> {
    self.taste.busy = false;
    if done.epoch != self.taste.epoch {
      return Vec::new();
    }
    if done.failed {
      let taste = &mut self.taste;
      taste.panics += 1;
      taste.drop_engine();
      // Asked again of the engine built once more, not a third time.
      if taste.panics >= MAX_PANICS {
        tracing::warn!("the recommendations stop until the next launch: their engine failed twice");
        let waiting = taste.give_up();
        return self.taste_unanswered(waiting);
      }
      return Vec::new();
    }
    if let Some(saved) = done.saved
      && !self.taste.loaded
    {
      self.taste.shown = saved.shown;
      let said = std::mem::replace(&mut self.taste.refused, saved.refused);
      self.taste.refused.join(said);
      self.taste.worlds = saved.worlds;
      self.taste.loaded = true;
    }
    if let Some(weights) = done.weights {
      self.taste.weights = Some(weights);
      self.taste.anew = false;
      self.taste.cleared = false;
    }
    let mut answered = Vec::new();
    for (row, number, answer) in done.answers {
      let current = |state: &&mut RowState| state.number == number && state.asked.is_some();
      if self.taste.rows.get_mut(row).as_ref().is_some_and(current) {
        let (mut list, mut notes, mut habits) = (Vec::new(), Vec::new(), Vec::new());
        let mut mixes = None;
        match answer {
          Answer::Picks(picks) => list = self.proposals(picks),
          Answer::Notes(told) => notes = told,
          Answer::Habits(told) => habits = told,
          Answer::Mixes(told) => {
            list = self.proposals(told.picks().cloned().collect());
            mixes = Some(told);
          }
        }
        let at = Some(self.clock.moment());
        if let Some(state) = self.taste.rows.get_mut(row) {
          state.asked = None;
          state.list = list;
          state.notes = notes;
          state.mixes = mixes;
          state.habits = habits;
          state.at = at;
          answered.push(row);
        }
      }
    }
    let mut effects = Vec::new();
    if done.learned || self.taste.dirty {
      effects.extend(self.taste_changed());
    }
    for row in answered {
      effects.extend(self.taste_answered(row, true));
    }
    effects
  }

  /// The tracks of these songs: those of the library, else what the reserve and the log tell of a YouTube title.
  pub(crate) fn tracks_of_songs(&self, ids: &[&SongId]) -> Vec<Option<Track>> {
    let data = &self.data;
    // Most tracks are told apart by their raw id, which costs nothing to compare.
    let raw: HashSet<&str> = ids
      .iter()
      .filter_map(|id| Some(id.as_str().split_once(':')?.1))
      .collect();
    let mut found: HashMap<SongId, &Track> = HashMap::new();
    for track in data
      .favorites
      .iter()
      .chain(&data.local_files)
      .chain(data.playlists.iter().flat_map(|playlist| &playlist.tracks))
      .chain(&data.history)
    {
      if track.id.as_deref().is_none_or(|id| raw.contains(id)) {
        found.entry(song_id(track, &data.platform)).or_insert(track);
      }
    }
    let described = |id: &SongId| {
      let video = id.as_str().strip_prefix("ytmusic:")?;
      let song = self.reserve.song(id).or_else(|| {
        let info = self.journal.log.song(id)?;
        Some(song_of(id.clone(), info))
      })?;
      Some(Track {
        id: Some(video.to_string()),
        platform: Some("ytmusic".to_string()),
        title: Some(song.title),
        artist: Some(song.artist),
        album: song.album,
        duration: song.seconds.map(f64::from),
        thumbnail: self.reserve.cover(id),
        ..Track::default()
      })
    };
    let track = |id: &&SongId| {
      let owned = found.get(*id).map(|track| Track::clone(track));
      owned.or_else(|| described(id))
    };
    ids.iter().map(track).collect()
  }

  pub(crate) fn proposals(&self, picks: Vec<Pick>) -> Vec<Proposal> {
    let ids: Vec<&SongId> = picks.iter().map(|pick| &pick.song).collect();
    let tracks = self.tracks_of_songs(&ids);
    picks
      .into_iter()
      .zip(tracks)
      .filter_map(|(pick, track)| {
        let track = track?;
        // Blocked or refused while the engine was at work.
        let kept = !self.data.is_blocked(&track) && !self.taste_refuses(&pick.song);
        kept.then_some(Proposal { track, pick })
      })
      .collect()
  }
}

#[cfg(test)]
#[path = "taste_tests.rs"]
mod tests;
