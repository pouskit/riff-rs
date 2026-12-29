//! What listens change: each waits in a queue until its worth is sure, then joins the log, the cards and the sums.

use crate::card::{Artist, Card, Chunked, Common, Entry, HALF, NONE, flag};
use crate::listen::{DeviceId, DeviceKind, End, Listen, Moment, Origin, Total};
use crate::same::Table;
use crate::worth::{self, Gestures, Judged, Pending};
use std::collections::VecDeque;

const HOUR_MS: f64 = 3_600_000.0;
pub(crate) const SESSION_GAP: i64 = 30 * 60_000;
/// Listens that may wait; beyond, the oldest is settled with what is known.
const WAITING: usize = 1024;
/// Listens a total is spread over.
const SPREAD: u32 = 16;

#[derive(Clone, Copy)]
pub(crate) struct Config {
  pub origin: i64,
  pub here: DeviceId,
  pub rest_days: [u8; 2],
}

/// Where the sessions of one device stand.
#[derive(Clone, Copy)]
struct Playing {
  device: DeviceId,
  start: i64,
  end: i64,
  session: u32,
  /// Skips in a row, and the group of the listen before.
  skips: u32,
  last: u32,
}

/// Everything listens change, cheap to copy.
#[derive(Clone, Default)]
pub(crate) struct State {
  pub cards: Chunked<Card>,
  pub journal: Chunked<Entry>,
  pub artists: Chunked<Artist>,
  pub common: Common,
  pub gestures: Gestures,
  /// Last and first sound of each entry of the table.
  pub heard: Chunked<i64>,
  pub started: Chunked<i64>,
  pub queue: VecDeque<Pending>,
  playing: Vec<Playing>,
  sessions: u32,
}

impl State {
  pub fn grow(&mut self, table: &Table) {
    while self.cards.len() < table.songs.len() {
      self.cards.push(Card::default());
      self.heard.push(i64::MIN);
      self.started.push(i64::MIN);
    }
    while self.artists.len() < table.artist_count() {
      self.artists.push(Artist::default());
    }
  }

  fn mark(&mut self, song: u32, start: i64, end: i64) {
    for (times, ms) in [(&mut self.started, start), (&mut self.heard, end)] {
      if let Some(last) = times.get_mut(song as usize) {
        *last = (*last).max(ms);
      }
    }
  }

  /// The same device, start and song count once.
  pub fn knows(&self, table: &Table, song: u32, device: DeviceId, ms: i64) -> bool {
    if self
      .started
      .get(song as usize)
      .is_none_or(|&last| ms > last)
    {
      return false;
    }
    let waiting = self
      .queue
      .iter()
      .any(|p| p.song == song && p.device == device && p.at.ms == ms && p.preset.is_none());
    let group = table.songs.get(song as usize).map_or(NONE, |s| s.group);
    let mut at = self
      .cards
      .get(group as usize)
      .map_or(NONE, |c| c.last_entry);
    while !waiting && let Some(e) = self.journal.get(at as usize) {
      if e.song == song && e.device == device && e.ms == ms && !e.is(flag::SUMMED) {
        return true;
      }
      at = e.prev;
    }
    waiting
  }

  pub fn push(&mut self, table: &Table, listen: &Listen) {
    let Some(song) = table.find(&listen.song) else {
      return;
    };
    let (device, start) = (listen.device.id, listen.start);
    if self.knows(table, song, device, start.ms) {
      return;
    }
    let seconds = table.songs.get(song as usize).and_then(|s| s.seconds);
    let end = Moment {
      ms: last_sound(listen, seconds),
      ..start
    };
    let sure = !listen.estimated;
    let first = listen
      .idle_start
      .filter(|_| sure)
      .map(|idle| self.gestures.read(device, start, idle));
    let last = listen
      .idle_end
      .filter(|_| sure)
      .and_then(|idle| self.gestures.read(device, end, idle).1);
    let pending = Pending {
      song,
      device,
      at: start,
      first_end: end.ms,
      last_end: end.ms,
      since: first.map(|f| f.0),
      before: first.and_then(|f| f.1).or(last.filter(|&g| g <= start.ms)),
      during: last.filter(|&g| g > start.ms),
      resumed: None,
      heard: listen.heard,
      end: listen.end,
      origin: listen.origin,
      picked: listen.picked,
      kept: listen.kept,
      muted: listen.muted,
      estimated: listen.estimated,
      known_kind: listen.device.kind != DeviceKind::Unknown,
      preset: None,
    };
    self.mark(song, start.ms, end.ms);
    self.wait(pending);
  }

  /// Queues a share of a total: a listen of a date guessed, on a device unknown.
  pub fn sum(&mut self, (ms, song, value): (i64, u32, f32)) {
    let pending = Pending {
      song,
      device: DeviceId(u64::MAX),
      at: Moment {
        ms,
        offset_minutes: 0,
      },
      first_end: ms,
      last_end: ms,
      since: None,
      before: None,
      during: None,
      resumed: None,
      heard: None,
      end: None,
      origin: Origin::Import,
      picked: false,
      kept: false,
      muted: false,
      estimated: true,
      known_kind: false,
      preset: Some(value),
    };
    self.mark(song, ms, ms);
    self.wait(pending);
  }

  fn wait(&mut self, pending: Pending) {
    let at = self.queue.partition_point(|p| p.at.ms <= pending.at.ms);
    self.queue.insert(at, pending);
  }

  /// Settles the head of the queue as long as it can. `now`: take it as the next gesture and settle everything.
  pub fn settle(&mut self, table: &Table, config: Config, now: Option<i64>) {
    while let Some(head) = self.queue.front() {
      let next = now.or_else(|| {
        let full = self.queue.len() > WAITING;
        self.queue.back().filter(|_| full).map(|p| p.at.ms)
      });
      if head.end == Some(End::Stop) {
        match self
          .queue
          .iter()
          .skip(1)
          .position(|p| p.device == head.device)
        {
          Some(later) if self.resumes(table, later + 1) => {
            self.join(table, config, later + 1);
            continue;
          }
          // The song may be taken up again when the application starts.
          None if self.queue.len() == 1 && next.is_none() => break,
          _ => {}
        }
      }
      let asleep = match worth::asleep(&self.queue, &self.gestures, next) {
        Some(asleep) => asleep,
        None if now.is_some() => false,
        None => break,
      };
      if let Some(head) = self.queue.pop_front() {
        self.apply(table, config, &head, asleep);
      }
    }
  }

  /// Whether the listen at `later` takes up the first of the queue where it stopped.
  fn resumes(&self, table: &Table, later: usize) -> bool {
    let (Some(head), Some(later)) = (self.queue.front(), self.queue.get(later)) else {
      return false;
    };
    let info = |song: u32| table.songs.get(song as usize);
    let (Some(one), Some(other)) = (info(head.song), info(later.song)) else {
      return false;
    };
    let heard = u64::from(head.heard.unwrap_or(0)) + u64::from(later.heard.unwrap_or(0));
    head.preset.is_none()
      && one.group == other.group
      && one.seconds.is_none_or(|s| heard <= u64::from(s) + 5)
  }

  fn join(&mut self, table: &Table, config: Config, later: usize) {
    let Some(later) = self.queue.remove(later) else {
      return;
    };
    let entry = self.line(config, &later, flag::ABSORBED);
    if let Some(head) = self.queue.front_mut() {
      head.heard = match (head.heard, later.heard) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
      };
      head.end = later.end;
      head.last_end = head.last_end.max(later.last_end);
      head.muted = later.muted;
      head.kept |= later.kept;
      let returned = later.gesture_after(head.at.ms);
      head.resumed = head.resumed.into_iter().chain(returned).min();
    }
    self.account(table, entry);
  }

  /// The line of a playback, before its worth is known.
  fn line(&self, config: Config, p: &Pending, extra: u16) -> Entry {
    let turns_at = self.gestures.quiet(p.at.day(0)).turns_at;
    let mut flags = extra;
    for (flag, holds) in [
      (flag::HOURLY, !p.estimated),
      (flag::KNOWN_KIND, p.known_kind),
      (flag::HERE, p.device == config.here),
      (
        flag::REST,
        config.rest_days.contains(&p.at.weekday(turns_at)),
      ),
      (
        flag::CHAINED,
        matches!(
          p.origin,
          Origin::Radio | Origin::ForYou | Origin::Now | Origin::Mix | Origin::Autoplay
        ),
      ),
      (
        flag::OWN,
        matches!(p.origin, Origin::Chosen | Origin::List | Origin::Shuffle),
      ),
    ] {
      if holds {
        flags |= flag;
      }
    }
    Entry {
      ms: p.at.ms,
      t: p.at.ms.saturating_sub(config.origin) as f64 / HOUR_MS,
      day: p.at.day(turns_at),
      song: p.song,
      device: p.device,
      prev: NONE,
      session: NONE,
      value: 0.0,
      skip: 0.0,
      hour: p.at.hour(),
      flags,
    }
  }

  fn apply(&mut self, table: &Table, config: Config, p: &Pending, asleep: bool) {
    let mut entry = self.line(config, p, 0);
    if let Some(value) = p.preset {
      entry.value = value;
      entry.flags = flag::SUMMED | entry.flags & flag::HERE;
      self.account(table, entry);
      return;
    }
    let Some(info) = table.songs.get(p.song as usize) else {
      return;
    };
    let at = match self.playing.iter().position(|d| d.device == p.device) {
      Some(at) => at,
      None => {
        self.playing.push(Playing {
          device: p.device,
          start: i64::MIN,
          end: i64::MIN,
          session: 0,
          skips: 0,
          last: NONE,
        });
        self.playing.len() - 1
      }
    };
    let mut apart = self.playing[at];
    // A listen told late, from before the session under way, is one on its own and leaves it as it is.
    let late = p.last_end.saturating_add(SESSION_GAP) < apart.start;
    let over = late || p.at.ms > apart.end.saturating_add(SESSION_GAP);
    let device = if late {
      &mut apart
    } else {
      &mut self.playing[at]
    };
    if device.end == i64::MIN || over {
      self.sessions = self.sessions.wrapping_add(1);
      device.session = self.sessions;
      (device.start, device.end) = (p.at.ms, p.last_end);
      (device.skips, device.last) = (0, NONE);
    } else {
      device.start = device.start.min(p.at.ms);
      device.end = device.end.max(p.last_end);
    }
    entry.session = device.session;
    match worth::judge(p, info.seconds, asleep) {
      Judged::Nothing => {}
      Judged::Skip => {
        device.skips = device.skips.saturating_add(1);
        device.last = NONE;
        entry.skip = 1.0 / device.skips as f32;
      }
      Judged::Listen(mut value) => {
        let longer = info
          .seconds
          .zip(p.heard)
          .is_some_and(|(seconds, heard)| u64::from(heard) * 2 >= u64::from(seconds) * 3);
        if value > 0.0 && (device.last == info.group || longer || p.kept) {
          value += 0.5;
        }
        entry.value = value;
        (device.skips, device.last) = (0, info.group);
      }
    }
    self.account(table, entry);
  }

  /// Adds a settled line to the log, the cards and the sums.
  fn account(&mut self, table: &Table, mut entry: Entry) {
    let Some(group) = table.songs.get(entry.song as usize).map(|s| s.group) else {
      return;
    };
    let artist = table.groups.get(group as usize).map_or(NONE, |g| g.artist);
    let line = u32::try_from(self.journal.len()).unwrap_or(NONE);
    let Some(card) = self.cards.get_mut(group as usize) else {
      return;
    };
    entry.prev = card.last_entry;
    card.last_entry = line;
    if !entry.is(flag::ABSORBED) {
      entry.flags &= !flag::NEW;
      if !card.played {
        entry.flags |= flag::NEW;
      }
      card.played = true;
    }
    if entry.skip > 0.0 && entry.is(flag::HERE) {
      card.skips += f64::from(entry.skip) * (entry.t / HALF[1]).exp2();
    }
    if entry.value > 0.0 {
      self.common.heard += u32::from(!card.any);
      card.hear(&entry, &self.common);
      if let Some(sums) = self.artists.get_mut(artist as usize) {
        sums.add(&entry);
      }
      self.common.add(&entry);
      self.common.follow(&entry, artist);
    }
    self.journal.push(entry);
  }

  /// Gives the artist of a card the listens it had before the artist was told.
  pub fn credit(&mut self, table: &Table, group: u32) {
    let Some(artist) = table.groups.get(group as usize).map(|g| g.artist) else {
      return;
    };
    let Some(sums) = self.artists.get_mut(artist as usize) else {
      return;
    };
    let mut at = self
      .cards
      .get(group as usize)
      .map_or(NONE, |c| c.last_entry);
    while let Some(entry) = self.journal.get(at as usize) {
      sums.add(entry);
      at = entry.prev;
    }
  }

  /// Counts the log again, once songs have been grouped otherwise.
  pub fn recount(&mut self, table: &Table) {
    let journal = std::mem::take(&mut self.journal);
    self.cards = Chunked::default();
    self.artists = Chunked::default();
    self.common = Common::default();
    while self.cards.len() < table.songs.len() {
      self.cards.push(Card::default());
    }
    while self.artists.len() < table.artist_count() {
      self.artists.push(Artist::default());
    }
    for entry in journal.iter_from(0) {
      self.account(table, entry.clone());
    }
  }
}

/// When a listen ended, `seconds` being the length of its song.
pub(crate) fn last_sound(listen: &Listen, seconds: Option<u32>) -> i64 {
  let lasted = listen.lasted.or(listen.heard).or(seconds).unwrap_or(240);
  // A longer one is damaged, and would pass for a song heard just now for years.
  let lasted = lasted.min(2 * 86_400);
  listen.start.ms.saturating_add(i64::from(lasted) * 1000)
}

/// The shares of a total: at most sixteen guessed listens from its first date to its last.
pub(crate) fn shares(total: &Total) -> impl Iterator<Item = (i64, f32)> {
  let count = total.plays.min(SPREAD);
  let value = (0.6 * f64::from(total.plays) / f64::from(count.max(1))) as f32;
  let (first, last) = (
    total.first_ms.min(total.last_ms),
    total.first_ms.max(total.last_ms),
  );
  (0..count).map(move |i| {
    let span = i128::from(last) - i128::from(first);
    let ms = match count {
      1 => last,
      _ => (i128::from(first) + span * i128::from(i) / i128::from(count - 1)) as i64,
    };
    (ms, value)
  })
}
