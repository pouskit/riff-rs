//! What a playback is worth: who was there when it played, and how much was heard.

use crate::listen::{DeviceId, End, Moment, Origin};
use std::collections::BTreeMap;
use std::collections::VecDeque;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
/// Seconds without a gesture from which a listen may be asleep, and from which it is heard from far away.
const DOZING: u32 = 15 * 60;
const FAR: u32 = 90 * 60;
/// A reading is taken a moment after the sound it belongs to, and cut to the second: a gesture this close to the
/// reading before is a new one.
const LATE: i64 = 2 * SECOND;
/// Days of gestures the quiet hours are learned from, and how many of them must hold one.
const LEARNED_FROM: i64 = 21;
const LEARNED_AT: usize = 7;
const ALL_HOURS: u32 = (1 << 24) - 1;

/// The hours when this person leaves their devices alone, as a set of bits.
#[derive(Clone, Copy)]
pub(crate) struct Quiet {
  hours: u32,
  pub turns_at: u8,
}

impl Quiet {
  /// 23:00 to 7:00.
  const DEFAULT: Self = Self {
    hours: 0x80_007F,
    turns_at: 4,
  };

  const fn holds(self, hour: u8) -> bool {
    self.hours >> hour & 1 != 0
  }

  /// The quiet hours and the two that lead to each.
  fn wide(self) -> u32 {
    let turn = |by: u32| (self.hours >> by | self.hours << (24 - by)) & ALL_HOURS;
    self.hours | turn(1) | turn(2)
  }

  /// The quietest six hours, widened to the neighbours nearly as quiet.
  fn learned(count: [u32; 24]) -> Self {
    let six = |start: usize| (0..6).map(|i| count[(start + i) % 24]).sum::<u32>();
    let best = (0..24).min_by_key(|&start| six(start)).unwrap_or(0);
    let mut sorted = count;
    sorted.sort_unstable();
    let twice_median = sorted[11] + sorted[12];
    let mut hours = 0_u32;
    for (hour, &gestures) in count.iter().enumerate() {
      let (after, before) = ((hour + 24 - best) % 24, (best + 24 - hour) % 24);
      let calm = 4 * gestures <= twice_median && (after < 9 || before < 3);
      if after < 6 || calm {
        hours |= 1 << hour;
      }
    }
    let quiet = |hour: usize| hours >> (hour % 24) & 1 != 0;
    let back = (1..24).take_while(|&i| quiet(best + 24 - i)).count();
    let length = (back + (0..24).take_while(|&i| quiet(best + i)).count()).min(24);
    Self {
      hours,
      turns_at: ((best + 24 - back + length / 2) % 24) as u8,
    }
  }
}

/// The gestures the log tells of: when each device was last touched, and at which hours of which days.
#[derive(Clone, Default)]
pub(crate) struct Gestures {
  /// Local day to the hours that saw a gesture.
  days: BTreeMap<i64, u32>,
  devices: Vec<Readings>,
}

/// The two latest readings of a device and its latest gesture.
#[derive(Clone, Copy)]
struct Readings {
  device: DeviceId,
  before: i64,
  last: i64,
  gesture: i64,
}

impl Gestures {
  /// One reading of the seconds since the last gesture. Returns for how long the device has been untouched, and the
  /// time of the gesture when the reading tells of a new one. The archive rounds these seconds down: unless fewer
  /// have passed than since the reading before, it is the same absence, begun at the gesture already known.
  pub fn read(&mut self, device: DeviceId, at: Moment, idle: u32) -> (u32, Option<i64>) {
    let idle_ms = i64::from(idle) * SECOND;
    let shown = at.ms.saturating_sub(idle_ms);
    let (since, new) = match self.devices.iter_mut().find(|d| d.device == device) {
      Some(known) => {
        // One song fading into the next is read before the other has ended.
        let previous = if at.ms >= known.last {
          known.before = known.last;
          known.last = at.ms;
          known.before
        } else {
          let previous = known.before;
          known.before = previous.max(at.ms);
          previous
        };
        let new = idle_ms < at.ms.saturating_sub(previous).saturating_add(LATE);
        if new {
          known.gesture = known.gesture.max(shown);
        }
        let absent = at.ms.saturating_sub(known.gesture).max(0) / SECOND;
        (idle.max(u32::try_from(absent).unwrap_or(u32::MAX)), new)
      }
      None => {
        self.devices.push(Readings {
          device,
          before: i64::MIN,
          last: at.ms,
          gesture: shown,
        });
        (idle, true)
      }
    };
    if new {
      let gesture = Moment { ms: shown, ..at };
      *self.days.entry(gesture.day(0)).or_default() |= 1 << gesture.hour();
    }
    (since, new.then_some(shown))
  }

  /// The quiet hours on a local day, from the days before it.
  pub fn quiet(&self, day: i64) -> Quiet {
    let mut count = [0_u32; 24];
    let mut days = 0;
    for (_, hours) in self.days.range(day.saturating_sub(LEARNED_FROM)..day) {
      days += 1;
      for (hour, total) in count.iter_mut().enumerate() {
        *total += hours >> hour & 1;
      }
    }
    if days < LEARNED_AT {
      Quiet::DEFAULT
    } else {
      Quiet::learned(count)
    }
  }
}

/// A playback waiting for what follows it to say what it is worth.
#[derive(Clone)]
pub(crate) struct Pending {
  pub song: u32,
  pub device: DeviceId,
  pub at: Moment,
  /// Last sound of this playback, and of the ones that took the song up again.
  pub first_end: i64,
  pub last_end: i64,
  /// Seconds without a gesture at the first sound.
  pub since: Option<u32>,
  /// Gestures its readings show: before the first sound, and while it played.
  pub before: Option<i64>,
  pub during: Option<i64>,
  /// First gesture shown by the playbacks joined to it.
  pub resumed: Option<i64>,
  pub heard: Option<u32>,
  pub end: Option<End>,
  pub origin: Origin,
  pub picked: bool,
  pub kept: bool,
  pub muted: bool,
  pub estimated: bool,
  pub known_kind: bool,
  /// A share of a `Total`: its value is given, and it belongs to no session.
  pub preset: Option<f32>,
}

impl Pending {
  /// The first gesture after `after` that this playback tells of.
  pub fn gesture_after(&self, after: i64) -> Option<i64> {
    [self.before, self.during, self.resumed]
      .into_iter()
      .flatten()
      .filter(|&g| g > after)
      .min()
  }
}

/// Whether the first of the queue played to nobody. `None`: it takes what follows to tell. `now`: a moment to take
/// as the next gesture when nothing else tells.
pub(crate) fn asleep(
  queue: &VecDeque<Pending>,
  gestures: &Gestures,
  now: Option<i64>,
) -> Option<bool> {
  let head = queue.front()?;
  let Some(since) = head.since else {
    return Some(false);
  };
  if head.estimated || since < DOZING || head.during.is_some() {
    return Some(false);
  }
  let gesture = head.at.ms.saturating_sub(i64::from(since) * SECOND);
  let next = queue
    .iter()
    .enumerate()
    .filter_map(|(i, p)| match i {
      0 => p.resumed.filter(|&g| g > head.at.ms),
      _ => p.gesture_after(head.at.ms),
    })
    .chain(now.filter(|&n| n > head.at.ms))
    .min();
  // Music that goes on, one song after the other.
  let mut sound = head.first_end;
  for p in queue.iter().skip(1).filter(|p| p.device == head.device) {
    if next.is_some_and(|n| p.at.ms >= n) || p.at.ms > sound.saturating_add(5 * MINUTE) {
      break;
    }
    sound = sound.max(p.first_end);
  }
  let played = sound.min(next.unwrap_or(i64::MAX)).saturating_sub(gesture) >= 6 * HOUR;
  let Some(next) = next else {
    return played.then_some(true);
  };
  let away = next.saturating_sub(gesture);
  let quiet = gestures.quiet(head.at.day(0));
  let hour = head.at.hour();
  Some(
    played
      || away >= 90 * MINUTE && quiet.holds(hour)
      || away >= 6 * HOUR && quiet.wide() >> hour & 1 != 0,
  )
}

pub(crate) enum Judged {
  /// Replaced at once, or nothing anybody meant.
  Nothing,
  Skip,
  Listen(f32),
}

/// What a playback counts for, before the bonus of a song played again.
pub(crate) fn judge(p: &Pending, seconds: Option<u32>, asleep: bool) -> Judged {
  let heard_under = |limit: f64| p.heard.is_some_and(|h| f64::from(h) < limit);
  let void = asleep || p.muted || p.origin == Origin::Jam;
  if p.end == Some(End::Other) && heard_under(10.0) {
    return Judged::Nothing;
  }
  let counted = seconds
    .filter(|&s| s > 0 && s < 60)
    .map_or(30.0, |s| f64::from(s) / 2.0);
  if p.end == Some(End::Next) && heard_under(counted) {
    return if void { Judged::Nothing } else { Judged::Skip };
  }
  if void {
    return Judged::Listen(0.0);
  }
  let base = match p.origin {
    _ if p.picked => 1.0,
    Origin::List | Origin::Shuffle | Origin::Chosen | Origin::Import => 0.6,
    _ => 0.3,
  };
  let share = match (p.heard, seconds) {
    (Some(heard), Some(seconds)) if seconds > 0 => {
      (2.0 * f64::from(heard) / f64::from(seconds)).min(1.0)
    }
    _ => 1.0,
  };
  let far = p.since.is_some_and(|s| s >= FAR) && p.during.is_none();
  Judged::Listen((base * share * if far { 0.5 } else { 1.0 }) as f32)
}
