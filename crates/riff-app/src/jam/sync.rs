//! Playback synchronization: estimated clock, expected position, correction decision. Pure functions:
//! the current instant is always passed as an argument.

use super::{CORRECTION_COOLDOWN, SEEK_THRESHOLD};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const MAX_SAMPLES: usize = 8;
/// Beyond it, the host position is no longer extrapolated: the engine stopped publishing.
const MAX_EXTRAPOLATION: Duration = Duration::from_secs(1);

/// Gap between the host clock and the guest clock, estimated from the smallest round trip.
#[derive(Debug, Clone, Default)]
pub struct ClockSync {
  /// `(rtt_ms, offset_ms)`, the most recent last.
  samples: VecDeque<(u64, i64)>,
}

impl ClockSync {
  fn push(&mut self, rtt: u64, offset: i64) {
    if self.samples.len() == MAX_SAMPLES {
      self.samples.pop_front();
    }
    self.samples.push_back((rtt, offset));
  }

  /// `t0`, `t2`: guest ms at send and receive; `t1`: host ms.
  /// `rtt = t2 - t0`, `offset = t1 - (t0 + rtt / 2)`. A `t2 < t0` (inconsistent clock) is ignored.
  pub fn add(&mut self, t0: u64, t1: u64, t2: u64) {
    let Some(rtt) = t2.checked_sub(t0) else {
      return;
    };
    let offset = i128::from(t1) - i128::from(t0 + rtt / 2);
    if let Ok(offset) = i64::try_from(offset) {
      self.push(rtt, offset);
    }
  }

  /// First gap, at `welcome`: `host - guest`, without round-trip measure.
  pub fn seed(&mut self, host_ms: u64, guest_ms: u64) {
    if let Ok(offset) = i64::try_from(i128::from(host_ms) - i128::from(guest_ms)) {
      self.push(u64::MAX, offset);
    }
  }

  /// Gap (ms) of the sample with the smallest round trip; the most recent breaks ties.
  #[must_use]
  pub fn offset(&self) -> Option<i64> {
    self
      .samples
      .iter()
      .rev()
      .min_by_key(|(rtt, _)| *rtt)
      .map(|&(_, offset)| offset)
  }
}

/// Local instant matching the host's `at_ms`; falls back to `now` if the computation goes out of bounds.
#[must_use]
pub fn host_to_local(at_ms: u64, offset_ms: i64, guest_epoch: Instant, now: Instant) -> Instant {
  let guest_ms = i128::from(at_ms) - i128::from(offset_ms);
  u64::try_from(guest_ms.unsigned_abs())
    .ok()
    .map(Duration::from_millis)
    .and_then(|gap| {
      // Negative: the host sent it before this guest connected.
      if guest_ms < 0 {
        guest_epoch.checked_sub(gap)
      } else {
        guest_epoch.checked_add(gap)
      }
    })
    .unwrap_or(now)
}

/// Playback time elapsed in media time: `elapsed × rate`.
fn scaled(elapsed: Duration, rate: f64) -> Duration {
  Duration::try_from_secs_f64(elapsed.as_secs_f64() * rate).unwrap_or(Duration::MAX)
}

/// Position the guest must have: `pos + (now - anchor) × rate` while playing, bounded to `duration`; frozen
/// otherwise. `rate` is the speed factor of the host engine.
#[must_use]
pub fn expected_position(
  pos_ms: u64,
  anchor: Instant,
  playing: bool,
  now: Instant,
  duration: Option<Duration>,
  rate: f64,
) -> Duration {
  let pos = Duration::from_millis(pos_ms);
  let position = if playing {
    if now >= anchor {
      pos.saturating_add(scaled(now.duration_since(anchor), rate))
    } else {
      pos.saturating_sub(scaled(anchor.duration_since(now), rate))
    }
  } else {
    pos
  };
  duration.map_or(position, |duration| position.min(duration))
}

/// Gap beyond `SEEK_THRESHOLD` and last correction older than `CORRECTION_COOLDOWN`.
#[must_use]
pub fn needs_correction(
  local: Duration,
  expected: Duration,
  last: Option<Instant>,
  now: Instant,
) -> bool {
  let gap = local.abs_diff(expected);
  gap > SEEK_THRESHOLD
    && last.is_none_or(|last| now.saturating_duration_since(last) > CORRECTION_COOLDOWN)
}

/// Host position at `now`: last engine position plus the time elapsed while playing (at most 1 s)
/// multiplied by `rate`.
#[must_use]
pub fn host_position(
  position: Duration,
  position_at: Option<Instant>,
  playing: bool,
  now: Instant,
  rate: f64,
) -> Duration {
  match position_at {
    Some(at) if playing => {
      position
        + scaled(
          now.saturating_duration_since(at).min(MAX_EXTRAPOLATION),
          rate,
        )
    }
    _ => position,
  }
}
