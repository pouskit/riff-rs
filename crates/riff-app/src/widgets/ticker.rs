//! Animation timer, synced to frames (decision 4): 60 Hz in a window, the rate of the screen when Riff fills it.
//! `window::frames()` always follows the screen: each message rebuilds the view, four times too often at 240 Hz.

use iced::widget::canvas::{self, Action, Event, Geometry};
use iced::{Rectangle, Renderer, Theme, mouse, window};
use std::time::{Duration, Instant};

/// Usual period.
pub const PERIOD: Duration = Duration::from_nanos(16_666_667);
/// A frame arriving slightly before the deadline counts: otherwise it would wait one more screen period.
const SLACK: Duration = Duration::from_millis(1);
/// Fastest screen followed.
const MAX_HZ: f32 = 240.0;
/// Late frames, less the half of those on time, after which the computer is judged too slow for the rate.
const TOO_LATE: u32 = 40;
/// A rate given up is tried again after this time.
const SLOW_FOR: Duration = Duration::from_secs(20);

/// Period that publishes every frame of a screen at `hz`: slightly shorter than its own, the screen sets the pace.
#[must_use]
pub fn screen_period(hz: f32) -> Duration {
  if hz < 64.0 {
    PERIOD
  } else {
    Duration::from_secs_f32(1.0 / (hz.min(MAX_HZ) + 2.0))
  }
}

/// Decision for a received frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
  /// Publish an animation frame.
  Publish,
  /// Wake the UI at this instant.
  WaitUntil(Instant),
}

/// Timer state.
#[derive(Debug, Clone, Copy, Default)]
pub struct TickerState {
  next: Option<Instant>,
  /// Last frame published by [`Self::paced_step`].
  last: Option<Instant>,
  late: u32,
  /// Times the rate was halved, until the given instant.
  slow: Option<(u32, Instant)>,
}

impl TickerState {
  /// Decides for a frame received at `now`. The deadline advances by a fixed period to avoid drift, except after a delay.
  pub fn step(&mut self, now: Instant, period: Duration) -> Step {
    let Some(next) = self.next else {
      self.next = Some(now + period);
      return Step::Publish;
    };
    if now + SLACK.min(period / 4) < next {
      return Step::WaitUntil(next);
    }
    let following = next + period;
    self.next = Some(if following <= now {
      now + period
    } else {
      following
    });
    Step::Publish
  }

  /// [`Self::step`], with the rate halved, never under 60 Hz, while the computer does not follow it.
  fn paced_step(&mut self, now: Instant, period: Duration) -> Step {
    self.slow = self.slow.filter(|(_, until)| now < *until);
    let halvings = self.slow.map_or(0, |(halvings, _)| halvings);
    let paced = (period * 2_u32.pow(halvings)).min(PERIOD.max(period));
    let step = self.step(now, paced);
    if step == Step::Publish
      && let Some(last) = self.last.replace(now)
      && paced < PERIOD
    {
      self.late = if now > last + paced * 3 / 2 {
        self.late + 2
      } else {
        self.late.saturating_sub(1)
      };
      if self.late >= TOO_LATE {
        self.late = 0;
        self.slow = Some((halvings + 1, now + SLOW_FOR));
      }
    }
    step
  }

  /// Next redraw instant for a widget that draws itself without publishing: the deadline `step` waits for, or the one it just set.
  pub fn deadline(&mut self, now: Instant, period: Duration) -> Instant {
    match self.step(now, period) {
      Step::WaitUntil(at) => at,
      Step::Publish => self.next.unwrap_or(now + period),
    }
  }
}

/// Sizeless widget that publishes the given message every `period` while it is in the view.
#[derive(Debug, Clone, Copy)]
pub struct Ticker<Message: Clone> {
  pub on_frame: fn(Instant) -> Message,
  pub period: Duration,
}

impl<Message: Clone> canvas::Program<Message> for Ticker<Message> {
  type State = TickerState;

  fn update(
    &self,
    state: &mut TickerState,
    event: &Event,
    _bounds: Rectangle,
    _cursor: mouse::Cursor,
  ) -> Option<Action<Message>> {
    let Event::Window(window::Event::RedrawRequested(now)) = event else {
      return None;
    };
    Some(match state.paced_step(*now, self.period) {
      Step::Publish => Action::publish((self.on_frame)(*now)),
      Step::WaitUntil(at) => Action::request_redraw_at(at),
    })
  }

  fn draw(
    &self,
    _state: &TickerState,
    _renderer: &Renderer,
    _theme: &Theme,
    _bounds: Rectangle,
    _cursor: mouse::Cursor,
  ) -> Vec<Geometry> {
    Vec::new()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  impl TickerState {
    fn usual(&mut self, now: Instant) -> Step {
      self.step(now, PERIOD)
    }
  }

  /// Messages published in two seconds by a screen at `hz` whose frames take `work` more than one of its periods.
  fn published(hz: f64, work: Duration) -> usize {
    let start = Instant::now();
    let frame = Duration::from_secs_f64(1.0 / hz) + work;
    let mut state = TickerState::default();
    (0..)
      .map(|index| start + frame * index)
      .take_while(|at| *at < start + Duration::from_secs(2))
      .filter(|at| state.paced_step(*at, screen_period(hz as f32)) == Step::Publish)
      .count()
  }

  #[test]
  fn a_fast_screen_gets_every_frame_when_riff_fills_it() {
    for hz in [75.0, 119.88, 144.0, 164.9, 240.0] {
      let count = published(hz, Duration::ZERO) as f64;
      assert!((count - 2.0 * hz).abs() <= 2.0, "{hz} Hz: {count}");
    }
    assert_eq!(screen_period(59.0), PERIOD);
    assert_eq!(screen_period(60.0), PERIOD);
    assert_eq!(screen_period(500.0), screen_period(240.0));
  }

  #[test]
  fn a_computer_too_slow_for_the_screen_gets_half_its_rate() {
    // Frames twice as long as asked: without the halving, the main thread would never rest.
    let start = Instant::now();
    let period = screen_period(165.0);
    let mut state = TickerState::default();
    let mut at = start;
    for _ in 0..60 {
      state.paced_step(at, period);
      at += period * 2;
    }
    assert!(state.slow.is_some());
    let mut kept = 0;
    for _ in 0..40 {
      kept += u32::from(state.paced_step(at, period) == Step::Publish);
      at += period;
    }
    assert!((19..=21).contains(&kept), "{kept} frames out of 40");
    // One slow moment is not a slow computer, and the full rate comes back later.
    let mut once = TickerState::default();
    once.paced_step(start, period);
    once.paced_step(start + Duration::from_secs(1), period);
    assert!(once.slow.is_none());
    at += SLOW_FOR;
    state.paced_step(at, period);
    assert_eq!(state.paced_step(at + period, period), Step::Publish);
  }

  #[test]
  fn the_first_frame_publishes() {
    assert_eq!(TickerState::default().usual(Instant::now()), Step::Publish);
  }

  #[test]
  fn an_early_frame_waits_for_the_deadline() {
    let start = Instant::now();
    let mut state = TickerState::default();
    state.usual(start);
    assert_eq!(
      state.usual(start + Duration::from_millis(4)),
      Step::WaitUntil(start + PERIOD)
    );
    assert_eq!(
      state.usual(start + Duration::from_millis(8)),
      Step::WaitUntil(start + PERIOD)
    );
  }

  #[test]
  fn a_frame_at_the_deadline_or_just_before_publishes() {
    let start = Instant::now();
    let mut state = TickerState::default();
    state.usual(start);
    assert_eq!(state.usual(start + PERIOD), Step::Publish);
    let mut near = TickerState::default();
    near.usual(start);
    assert_eq!(
      near.usual(start + PERIOD - Duration::from_micros(900)),
      Step::Publish
    );
    let mut far = TickerState::default();
    far.usual(start);
    assert!(matches!(
      far.usual(start + PERIOD - Duration::from_millis(2)),
      Step::WaitUntil(_)
    ));
  }

  #[test]
  fn the_cadence_does_not_drift_on_a_fast_screen() {
    // 240 Hz: one frame every 4.1667 ms. Publishing every 4 frames gives exactly 60 Hz.
    let start = Instant::now();
    let mut state = TickerState::default();
    let mut published = 0;
    for frame in 0..=2400_u32 {
      if state.usual(start + Duration::from_nanos(4_166_667) * frame) == Step::Publish {
        published += 1;
      }
    }
    assert_eq!(published, 601);
  }

  #[test]
  fn a_60_hz_screen_publishes_every_frame() {
    let start = Instant::now();
    let mut state = TickerState::default();
    for frame in 0..600_u32 {
      assert_eq!(
        state.usual(start + PERIOD * frame),
        Step::Publish,
        "frame {frame}"
      );
    }
  }

  #[test]
  fn a_late_frame_does_not_cause_a_burst() {
    let start = Instant::now();
    let mut state = TickerState::default();
    state.usual(start);
    let late = start + Duration::from_millis(500);
    assert_eq!(state.usual(late), Step::Publish);
    assert_eq!(
      state.usual(late + Duration::from_millis(1)),
      Step::WaitUntil(late + PERIOD)
    );
  }

  #[test]
  fn the_first_deadline_is_one_period_ahead() {
    let start = Instant::now();
    assert_eq!(
      TickerState::default().deadline(start, PERIOD),
      start + PERIOD
    );
  }

  #[test]
  fn an_early_redraw_keeps_the_same_deadline() {
    let start = Instant::now();
    let mut state = TickerState::default();
    let first = state.deadline(start, PERIOD);
    assert_eq!(
      state.deadline(start + Duration::from_millis(4), PERIOD),
      first
    );
    assert_eq!(
      state.deadline(start + Duration::from_millis(8), PERIOD),
      first
    );
  }

  #[test]
  fn deadlines_are_one_period_apart_on_a_fast_screen() {
    let start = Instant::now();
    let mut state = TickerState::default();
    let mut deadlines = Vec::new();
    for frame in 0..=2400_u32 {
      let at = state.deadline(start + Duration::from_nanos(4_166_667) * frame, PERIOD);
      if deadlines.last() != Some(&at) {
        deadlines.push(at);
      }
    }
    assert_eq!(deadlines.len(), 601);
    for pair in deadlines.windows(2) {
      assert_eq!(pair[1] - pair[0], PERIOD);
    }
  }
}
