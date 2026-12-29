//! The time and the date the application goes by, read in one place: a test sets them.

use crate::listen_months::MonthKey;
use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use riff_taste::Moment;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Clock {
  #[default]
  System,
  /// Stands still.
  Fixed(Moment),
}

impl Clock {
  /// `ms` since 1970 in UTC, `offset_minutes` ahead of it.
  #[must_use]
  pub const fn fixed(ms: i64, offset_minutes: i16) -> Self {
    Self::Fixed(Moment { ms, offset_minutes })
  }

  #[must_use]
  pub fn ms(self) -> i64 {
    match self {
      Self::System => riff_core::util::now_millis() as i64,
      Self::Fixed(moment) => moment.ms,
    }
  }

  /// The offset is the one of this instant: it follows summer time and trips.
  #[must_use]
  pub fn moment(self) -> Moment {
    self.moment_at(self.ms())
  }

  /// The instant `ms` in the zone of the listener. A fixed clock keeps its offset.
  #[must_use]
  pub fn moment_at(self, ms: i64) -> Moment {
    let offset_minutes = match self {
      Self::System => {
        let offset = Timestamp::from_millisecond(ms)
          .map_or(Offset::UTC, |at| TimeZone::system().to_offset(at));
        (offset.seconds() / 60) as i16
      }
      Self::Fixed(moment) => moment.offset_minutes,
    };
    Moment { ms, offset_minutes }
  }

  /// Month of the listening figures, in local time.
  #[must_use]
  pub fn month(self) -> Option<MonthKey> {
    match self {
      Self::System => MonthKey::now(),
      Self::Fixed(moment) => {
        let offset = Offset::from_seconds(i32::from(moment.offset_minutes) * 60).ok()?;
        MonthKey::at(moment.ms, &TimeZone::fixed(offset))
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_offset_gives_the_local_time_of_the_system() {
    let now = Clock::System.moment();
    let local = Timestamp::from_millisecond(now.ms + i64::from(now.offset_minutes) * 60_000);
    let expected = Timestamp::from_millisecond(now.ms).map(|at| TimeZone::system().to_datetime(at));
    assert_eq!(
      local.map(|at| TimeZone::UTC.to_datetime(at)).ok(),
      expected.ok()
    );
  }
}
