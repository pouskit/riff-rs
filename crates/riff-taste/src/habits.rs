//! The songs the listener comes back to on a rhythm of their own, as the cards remember it.

use crate::card::{Card, Common, Habit};
use crate::engine::Engine;
use crate::facts::Now;
use crate::song::SongId;

/// Proof of a habit of the hour or of the week from which it is told.
const PROVEN: f32 = 0.5;
/// Days of the last fourteen from which a song is one of these days.
const DAYS: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Routine {
  /// Around this hour of the clock of the listener.
  Hour(u8),
  Weekends,
  Weekdays,
  /// Many days of the last two weeks.
  Days,
}

/// The rhythm of a song and how sure it is, 0 to 1.
fn routine(card: &Card, day: i64, t: f64, common: &Common) -> Option<(f64, Routine)> {
  let hour = card.habit[Habit::Hour as usize];
  let week = card.habit[Habit::Week as usize];
  if hour >= PROVEN && hour >= week {
    let usual = card.usual_hour(common)?;
    return Some((f64::from(hour), Routine::Hour(usual)));
  }
  if week >= PROVEN {
    let (rest, all) = card.around(Habit::Week, 1, t, common);
    let routine = if rest > all * common.usual(Habit::Week, 1, t) {
      Routine::Weekends
    } else {
      Routine::Weekdays
    };
    return Some((f64::from(week), routine));
  }
  let since = day.saturating_sub(card.day).max(0);
  if card.listens == 0 || since >= 14 {
    return None;
  }
  let days = (card.seen & ((1 << (14 - since)) - 1)).count_ones();
  (days >= DAYS).then(|| (f64::from(days) / 14.0, Routine::Days))
}

impl Engine {
  /// At most `places` songs with a habit, the surest first. Whether one may be proposed is not looked at.
  #[must_use]
  pub fn habits(&self, now: &Now, places: usize) -> Vec<(SongId, Routine)> {
    let view = self.view(now.at);
    let at = self.moment(&view, now.at);
    let cards = view.cards.iter_from(0).zip(&self.table.groups);
    let mut found: Vec<(f64, &SongId, Routine)> = cards
      .filter(|(_, of)| !of.refused)
      .filter_map(|(card, of)| {
        let (sure, routine) = routine(card, at.day, at.t, &view.common)?;
        // The version heard last names the song.
        let heard = |song: u32| view.heard.get(song as usize).copied();
        let (_, info) = of
          .members
          .iter()
          .filter_map(|&song| Some((heard(song), self.table.songs.get(song as usize)?)))
          .filter(|(_, info)| info.titled && !info.gone)
          .max_by_key(|one| one.0)?;
        Some((sure, &info.id, routine))
      })
      .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let kept = found.into_iter().take(places);
    kept.map(|(_, id, routine)| (id.clone(), routine)).collect()
  }
}
