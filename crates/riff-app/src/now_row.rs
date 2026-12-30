//! The row of the moment, first on the home: known songs in columns of four, each under its reason. An answer never
//! reorders what is on the screen.

use crate::app::{App, Effect};
use crate::prefs::NOW_SECTION;
use crate::refusals::Slot;
use crate::screens::Screen;
use crate::taste::{NOW, Proposal, Songs, Wanted, song_id};
use crate::user_data::{Track, UserData};
use riff_taste::{Moment, Pick, Signal, SongId, Usage, Why, WorldId};
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

const PLACES: usize = 24;
/// Fewer songs than this make no row.
pub(crate) const MIN_SONGS: usize = 8;
const COLUMN: usize = 4;
const STALE_MS: i64 = 60 * 60 * 1000;
/// An answer this quick comes with the page: nobody has read the old row yet.
pub(crate) const SOON_MS: i64 = 700;
/// The hour the day of the listener turns, as for what was shown.
const TURNS_AT: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
  Morning,
  Afternoon,
  Evening,
  Night,
  /// The same of the world of the song: this very song may have been heard at any time.
  MorningKind,
  AfternoonKind,
  EveningKind,
  NightKind,
  Weekend,
  Weekdays,
  Repeat,
  Daily,
  Recent,
  LeftAside,
  Due,
  Liked,
  Good,
}

impl Reason {
  pub(crate) const fn of(why: &Why, hour: u8, day_off: bool) -> Self {
    let Why::Signal(signal) = why else {
      return Self::Good;
    };
    match signal {
      Signal::Hour => match Slot::of(hour) {
        Slot::Morning => Self::Morning,
        Slot::Afternoon => Self::Afternoon,
        Slot::Evening => Self::Evening,
        Slot::Night => Self::Night,
      },
      Signal::WorldHour => match Slot::of(hour) {
        Slot::Morning => Self::MorningKind,
        Slot::Afternoon => Self::AfternoonKind,
        Slot::Evening => Self::EveningKind,
        Slot::Night => Self::NightKind,
      },
      Signal::Week if day_off => Self::Weekend,
      Signal::Week => Self::Weekdays,
      Signal::Burst3 | Signal::ArtistBurst => Self::Repeat,
      Signal::Regular => Self::Daily,
      Signal::JustHeard | Signal::Heard3 => Self::Recent,
      Signal::Plays180 => Self::LeftAside,
      Signal::Due => Self::Due,
      Signal::Liked => Self::Liked,
      _ => Self::Good,
    }
  }

  /// What the column says over its songs; nothing when there is nothing to say.
  #[must_use]
  pub const fn label(self) -> Option<&'static str> {
    Some(match self {
      Self::Morning => "Often in the morning",
      Self::Afternoon => "Often in the afternoon",
      Self::Evening => "Often in the evening",
      Self::Night => "Often at night",
      Self::MorningKind => "What you play in the morning",
      Self::AfternoonKind => "What you play in the afternoon",
      Self::EveningKind => "What you play in the evening",
      Self::NightKind => "What you play at night",
      Self::Weekend => "Your weekend songs",
      Self::Weekdays => "Your weekday songs",
      Self::Repeat => "On repeat these days",
      Self::Daily => "Almost every day",
      Self::Recent => "Heard these last days",
      Self::LeftAside => "Loved, left aside lately",
      Self::Due => "Time to hear them again",
      Self::Liked => "From your liked songs",
      Self::Good => return None,
    })
  }

  /// The reason of a column: that of its first song, said only when another one shares it.
  fn shared(mut reasons: impl Iterator<Item = Self>) -> Self {
    let first = reasons.next().unwrap_or(Self::Good);
    if reasons.any(|reason| reason == first) {
      first
    } else {
      Self::Good
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowColumn {
  /// Its songs in the row.
  pub range: Range<usize>,
  pub reason: Reason,
}

/// Columns of one world each while a world has four songs left, led by the best ranked; what remains closes the row.
/// Returns the order of the songs, as places in `picks`, and the columns over that order.
fn columns(picks: &[Pick], hour: u8, day_off: bool) -> (Vec<usize>, Vec<NowColumn>) {
  let ranked: Vec<(usize, WorldId, Reason)> = picks
    .iter()
    .enumerate()
    .map(|(at, pick)| (at, pick.world, Reason::of(&pick.why, hour, day_off)))
    .collect();
  let mut free = ranked;
  let mut order = Vec::with_capacity(picks.len());
  let mut columns = Vec::new();
  let mut push = |column: &[(usize, WorldId, Reason)]| {
    let start = order.len();
    order.extend(column.iter().map(|song| song.0));
    columns.push(NowColumn {
      range: start..order.len(),
      reason: Reason::shared(column.iter().map(|song| song.2)),
    });
  };
  loop {
    let mut left: HashMap<WorldId, usize> = HashMap::new();
    for (_, world, _) in &free {
      *left.entry(*world).or_default() += 1;
    }
    let big = |song: &&(usize, WorldId, Reason)| left.get(&song.1).is_some_and(|&n| n >= COLUMN);
    let Some(&first) = free.iter().find(big) else {
      break;
    };
    let mates = free
      .iter()
      .filter(|song| song.0 != first.0 && song.1 == first.1);
    let alike = mates.clone().filter(|song| song.2 == first.2);
    let others = mates.filter(|song| song.2 != first.2);
    let column: Vec<_> = std::iter::once(&first)
      .chain(alike.chain(others).take(COLUMN - 1))
      .copied()
      .collect();
    free.retain(|song| column.iter().all(|taken| taken.0 != song.0));
    push(&column);
  }
  free.chunks(COLUMN).for_each(&mut push);
  (order, columns)
}

/// The songs of one answer, in the order shown.
#[derive(Debug, Clone, Default)]
pub struct NowList {
  pub tracks: Vec<Track>,
  /// What the engine knows each track by, and why it is there.
  songs: Vec<(SongId, Reason)>,
  pub columns: Vec<NowColumn>,
}

impl NowList {
  fn new(proposals: &[&Proposal], hour: u8, day_off: bool) -> Self {
    if proposals.len() < MIN_SONGS {
      return Self::default();
    }
    let picks: Vec<Pick> = proposals.iter().map(|one| one.pick.clone()).collect();
    let (order, columns) = columns(&picks, hour, day_off);
    let ordered = order.iter().filter_map(|&at| proposals.get(at));
    Self {
      tracks: ordered.clone().map(|one| one.track.clone()).collect(),
      songs: ordered
        .map(|one| {
          let reason = Reason::of(&one.pick.why, hour, day_off);
          (one.pick.song.clone(), reason)
        })
        .collect(),
      columns,
    }
  }

  /// The reason this song was put in the row for.
  pub(crate) fn reason_of(&self, id: &SongId) -> Option<Reason> {
    let song = self.songs.iter().find(|song| song.0 == *id);
    song.map(|song| song.1)
  }

  fn ids(&self) -> Vec<SongId> {
    self.songs.iter().map(|song| song.0.clone()).collect()
  }

  /// Drops the tracks not kept: each stays in its column. `true` if any went.
  fn retain(&mut self, keep: impl Fn(&Track) -> bool) -> bool {
    let kept: Vec<bool> = self.tracks.iter().map(keep).collect();
    if kept.iter().all(|&kept| kept) {
      return false;
    }
    let mut flags = kept.iter();
    self.tracks.retain(|_| flags.next() == Some(&true));
    let mut flags = kept.iter();
    self.songs.retain(|_| flags.next() == Some(&true));
    let mut end = 0;
    let songs = &self.songs;
    self.columns.retain_mut(|column| {
      let left = column.range.clone();
      let left = left.filter(|&at| kept.get(at) == Some(&true)).count();
      column.range = end..end + left;
      end += left;
      let reasons = songs.get(column.range.clone()).unwrap_or_default();
      column.reason = Reason::shared(reasons.iter().map(|song| song.1));
      left > 0
    });
    true
  }
}

/// The row of the moment, as the home holds it.
#[derive(Debug, Clone, Default)]
pub struct NowRow {
  pub list: NowList,
  /// Answered while the row was under the eyes: shown at the next visit.
  next: Option<NowList>,
  /// When the last question was asked.
  pub asked: Option<Moment>,
  /// With the day, which draw: "Refresh" asks for another one.
  pub draw: u32,
  /// The next answer is shown at once.
  forced: bool,
  /// When the home was opened on a row too old, in ms.
  opened: Option<i64>,
  /// An answer came, or never will.
  answered: bool,
  /// Changes with what is shown and with each visit: what was seen is counted anew.
  pub(crate) serial: u32,
  /// The middle of the row is on the page.
  row_seen: bool,
  /// Columns in the part of the row that shows.
  seen: BTreeSet<usize>,
}

impl NowRow {
  pub fn tracks_mut(&mut self) -> impl Iterator<Item = &mut Track> {
    let next = self.next.iter_mut().flat_map(|next| &mut next.tracks);
    self.list.tracks.iter_mut().chain(next)
  }

  /// Sensors fire again, and tell what they see.
  fn look_again(&mut self) {
    self.serial = self.serial.wrapping_add(1);
    self.row_seen = false;
    self.seen.clear();
  }

  fn show(&mut self, list: NowList) {
    self.list = list;
    self.look_again();
  }
}

/// The row as it was before songs left it, and what it held just after.
#[derive(Debug, Clone, Default)]
pub(crate) struct NowTaken {
  draw: u32,
  list: Option<(NowList, Vec<SongId>)>,
  next: Option<(NowList, Vec<SongId>)>,
}

/// `list` without what is not kept, and what gives it back.
fn take_out(list: &mut NowList, keep: &impl Fn(&Track) -> bool) -> Option<(NowList, Vec<SongId>)> {
  if list.tracks.iter().all(keep) {
    return None;
  }
  let before = list.clone();
  list.retain(keep);
  Some((before, list.ids()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NowMessage {
  Refresh,
  /// The row stayed on the page, or left it.
  Row(bool),
  /// This column stayed in the row's view, or left it.
  Column(usize, bool),
}

impl App {
  /// Asks for the row of the moment; nothing while its section is hidden.
  pub(crate) fn now_ask(&mut self) {
    if !self.home_section_shown(NOW_SECTION) {
      return;
    }
    let platform = &self.data.platform;
    let recent = self.recent_tracks();
    // "Jump back in" shows these already.
    let hidden = recent
      .iter()
      .map(|track| song_id(track, platform))
      .collect();
    let wanted = Wanted {
      places: PLACES,
      usage: Usage::Home,
      songs: Songs::Known,
      hidden,
      discover: false,
      draw: self.ui.home.now.draw,
    };
    self.ui.home.now.asked = Some(self.clock.moment());
    if !self.ask_taste(NOW, wanted) {
      self.ui.home.now.answered = true;
      self.ui.home.now.forced = false;
    }
  }

  /// The songs of the row on the screen: no other row of the home holds them.
  pub fn now_songs(&self) -> impl Iterator<Item = &SongId> {
    self.ui.home.now.list.songs.iter().map(|song| &song.0)
  }

  /// Asks, and shows the answer as soon as it comes.
  pub(crate) fn now_force(&mut self) {
    self.ui.home.now.forced = true;
    self.now_ask();
  }

  /// The home comes on screen: what waited is shown, and an old answer is asked again.
  pub(crate) fn now_home_shown(&mut self) {
    let row = &mut self.ui.home.now;
    match row.next.take() {
      Some(next) => row.show(next),
      None => row.look_again(),
    }
    let now = self.clock.moment();
    let stale = row.asked.is_none_or(|asked| {
      !(0..STALE_MS).contains(&now.ms.saturating_sub(asked.ms))
        || now.day(TURNS_AT) != asked.day(TURNS_AT)
    });
    if stale && self.ui.home.started {
      self.ui.home.now.opened = Some(now.ms);
      self.now_ask();
    }
  }

  /// The listens were cleared or replaced: nothing of the old row stays.
  pub(crate) fn now_reset(&mut self) {
    let row = &mut self.ui.home.now;
    row.show(NowList::default());
    row.next = None;
    row.asked = None;
    row.answered = false;
    if self.ui.home.started {
      self.now_ask();
    }
  }

  /// The engine has answered the row of the moment, or never will.
  pub(crate) fn now_answered(&mut self, answered: bool) -> Vec<Effect> {
    if answered {
      let proposals = self.taste_list(NOW).to_vec();
      self.now_take(&proposals);
    } else {
      self.ui.home.now.answered = true;
      self.ui.home.now.forced = false;
    }
    self.mixes_after_now();
    Vec::new()
  }

  fn now_take(&mut self, proposals: &[Proposal]) {
    // Blocked while the answer was on its way.
    let proposals: Vec<&Proposal> = proposals
      .iter()
      .filter(|one| !self.data.is_blocked(&one.track))
      .collect();
    let moment = self.clock.moment();
    let list = NowList::new(&proposals, moment.hour(), self.day_off());
    let watched = self.screen == Screen::Home && !self.ui.home.now.list.tracks.is_empty();
    let row = &mut self.ui.home.now;
    row.answered = true;
    let opened = row.opened.take();
    let soon = opened.is_some_and(|at| (0..SOON_MS).contains(&moment.ms.saturating_sub(at)));
    if std::mem::take(&mut row.forced) || soon || !watched {
      row.next = None;
      row.show(list);
    } else {
      row.next = Some(list);
    }
  }

  /// These songs leave at once, without moving the others.
  pub(crate) fn now_without(&mut self, gone: &impl Fn(&Track) -> bool) -> NowTaken {
    let row = &mut self.ui.home.now;
    let keep = |track: &Track| !gone(track);
    let taken = NowTaken {
      draw: row.draw,
      list: take_out(&mut row.list, &keep),
      next: row.next.as_mut().and_then(|next| take_out(next, &keep)),
    };
    if taken.list.is_some() {
      row.look_again();
    }
    taken
  }

  /// Undoes [`App::now_without`], unless another row took the place since.
  pub(crate) fn now_give_back(&mut self, taken: NowTaken) {
    let row = &mut self.ui.home.now;
    if row.draw != taken.draw {
      return;
    }
    if let Some((before, after)) = taken.list
      && row.list.ids() == after
    {
      row.show(before);
    }
    if let (Some((before, after)), Some(next)) = (taken.next, &mut row.next)
      && next.ids() == after
    {
      *next = before;
    }
  }

  /// Blocked songs leave at once, without moving the others.
  pub(crate) fn now_purge(&mut self) {
    let data: &UserData = &self.data;
    let keep = |track: &Track| !data.is_blocked(track);
    let row = &mut self.ui.home.now;
    if let Some(next) = &mut row.next {
      next.retain(keep);
    }
    if row.list.retain(keep) {
      row.look_again();
    }
  }

  /// The first answer is still to come, and the listens can fill a row: its height is kept.
  pub(crate) fn now_waiting(&self) -> bool {
    let row = &self.ui.home.now;
    !row.answered
      && (row.asked.is_some() || !self.ui.home.started)
      && self.data.history.len() >= MIN_SONGS
  }

  pub(crate) fn now_message(&mut self, message: NowMessage) -> Vec<Effect> {
    let row = &mut self.ui.home.now;
    match message {
      NowMessage::Refresh => {
        row.draw = row.draw.wrapping_add(1);
        self.now_force();
        return Vec::new();
      }
      NowMessage::Row(seen) => row.row_seen = seen,
      NowMessage::Column(at, true) => {
        row.seen.insert(at);
      }
      NowMessage::Column(at, false) => {
        row.seen.remove(&at);
      }
    }
    self.now_count()
  }

  /// The songs of the columns the listener has in front of them.
  fn now_on_screen(&self) -> Vec<SongId> {
    let row = &self.ui.home.now;
    let front = self.focused && !self.is_minimized() && !self.expanded_shown();
    if !(front && row.row_seen && self.screen == Screen::Home) {
      return Vec::new();
    }
    let columns = row.seen.iter().filter_map(|&at| row.list.columns.get(at));
    let songs = columns.filter_map(|column| row.list.songs.get(column.range.clone()));
    songs.flatten().map(|song| song.0.clone()).collect()
  }

  /// Tells the engine what was shown, which rests songs shown and never played.
  pub(crate) fn now_count(&mut self) -> Vec<Effect> {
    let ids = self.now_on_screen();
    if ids.is_empty() {
      return Vec::new();
    }
    self.taste_shown(&ids).into_iter().collect()
  }
}

#[cfg(test)]
#[path = "now_row_tests.rs"]
mod tests;
