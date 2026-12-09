//! Animation timer at 60 Hz, synced to frames (decision 4). `window::frames()` follows the screen refresh,
//! 240 Hz on the measuring machine: each message would rebuild the view four times too often.

use iced::widget::canvas::{self, Action, Event, Geometry};
use iced::{Rectangle, Renderer, Theme, mouse, window};
use std::time::{Duration, Instant};

/// Target period.
pub const PERIOD: Duration = Duration::from_nanos(16_666_667);
/// A frame arriving slightly before the deadline counts: otherwise it would wait one more screen period.
const SLACK: Duration = Duration::from_millis(1);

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
}

impl TickerState {
  /// Decides for a frame received at `now`. The deadline advances by a fixed period to avoid drift, except after a delay.
  pub fn step(&mut self, now: Instant) -> Step {
    let Some(next) = self.next else {
      self.next = Some(now + PERIOD);
      return Step::Publish;
    };
    if now + SLACK < next {
      return Step::WaitUntil(next);
    }
    let following = next + PERIOD;
    self.next = Some(if following <= now {
      now + PERIOD
    } else {
      following
    });
    Step::Publish
  }

  /// Next redraw instant for a widget that draws itself without publishing: the deadline `step` waits for, or the one it just set.
  pub fn deadline(&mut self, now: Instant) -> Instant {
    match self.step(now) {
      Step::WaitUntil(at) => at,
      Step::Publish => self.next.unwrap_or(now + PERIOD),
    }
  }
}

/// Sizeless widget that publishes the given message at 60 Hz while it is in the view.
#[derive(Debug, Clone, Copy)]
pub struct Ticker<Message: Clone> {
  pub on_frame: fn(Instant) -> Message,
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
    Some(match state.step(*now) {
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

  #[test]
  fn the_first_frame_publishes() {
    assert_eq!(TickerState::default().step(Instant::now()), Step::Publish);
  }

  #[test]
  fn an_early_frame_waits_for_the_deadline() {
    let start = Instant::now();
    let mut state = TickerState::default();
    state.step(start);
    assert_eq!(
      state.step(start + Duration::from_millis(4)),
      Step::WaitUntil(start + PERIOD)
    );
    assert_eq!(
      state.step(start + Duration::from_millis(8)),
      Step::WaitUntil(start + PERIOD)
    );
  }

  #[test]
  fn a_frame_at_the_deadline_or_just_before_publishes() {
    let start = Instant::now();
    let mut state = TickerState::default();
    state.step(start);
    assert_eq!(state.step(start + PERIOD), Step::Publish);
    let mut near = TickerState::default();
    near.step(start);
    assert_eq!(
      near.step(start + PERIOD - Duration::from_micros(900)),
      Step::Publish
    );
    let mut far = TickerState::default();
    far.step(start);
    assert!(matches!(
      far.step(start + PERIOD - Duration::from_millis(2)),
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
      if state.step(start + Duration::from_nanos(4_166_667) * frame) == Step::Publish {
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
        state.step(start + PERIOD * frame),
        Step::Publish,
        "frame {frame}"
      );
    }
  }

  #[test]
  fn a_late_frame_does_not_cause_a_burst() {
    let start = Instant::now();
    let mut state = TickerState::default();
    state.step(start);
    let late = start + Duration::from_millis(500);
    assert_eq!(state.step(late), Step::Publish);
    assert_eq!(
      state.step(late + Duration::from_millis(1)),
      Step::WaitUntil(late + PERIOD)
    );
  }

  #[test]
  fn the_first_deadline_is_one_period_ahead() {
    let start = Instant::now();
    assert_eq!(TickerState::default().deadline(start), start + PERIOD);
  }

  #[test]
  fn an_early_redraw_keeps_the_same_deadline() {
    let start = Instant::now();
    let mut state = TickerState::default();
    let first = state.deadline(start);
    assert_eq!(state.deadline(start + Duration::from_millis(4)), first);
    assert_eq!(state.deadline(start + Duration::from_millis(8)), first);
  }

  #[test]
  fn deadlines_are_one_period_apart_on_a_fast_screen() {
    let start = Instant::now();
    let mut state = TickerState::default();
    let mut deadlines = Vec::new();
    for frame in 0..=2400_u32 {
      let at = state.deadline(start + Duration::from_nanos(4_166_667) * frame);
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
